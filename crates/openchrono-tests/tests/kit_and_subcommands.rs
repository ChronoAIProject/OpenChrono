//! Integration and counterexample tests for `openchrono kit`, `openchrono verus`
//! and `openchrono rehearse`.

use openchrono::ci_cmd::{
    execute_auto_merge, execute_landed_check, execute_publish_release, execute_release_tag,
};
use openchrono::kit::{
    FORBIDDEN_HOST_PATHS, GUIDELINES, SKILLS, check_checkout, export_plugin,
    extract_documented_proven_functions, format_third_party_licenses_markdown, heading_anchor,
    load_plugin_sources, parse_zip_archive, resolve_locked_third_party_licenses, validate_plugin,
    verify_checkout_licenses, verify_third_party_licenses_markdown,
};
use openchrono::local_ci::sha256_hex;
use openchrono::rehearse::{
    RehearseMode, check_compose_model, is_integrated_docker_builder, is_loopback_port_binding,
    parse_rehearse_args, validate_compose_model,
};
use openchrono::verus_cmd::{
    VerusMode, VerusPin, load_verus_registry, parse_and_verify_verus_json, parse_verus_args,
};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap()
}

fn clone_plugin_to_temp() -> (tempfile::TempDir, PathBuf) {
    let ws = workspace_root();
    let sources = load_plugin_sources(&ws, None).expect("load workspace plugin sources");
    let tmp = tempfile::Builder::new()
        .prefix("openchrono-kit-")
        .tempdir()
        .unwrap();
    let root = tmp.path().canonicalize().unwrap();
    for (rel, bytes) in sources {
        let full = root.join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, bytes).unwrap();
    }
    (tmp, root)
}

fn commit_temp_repo(root: &Path) -> String {
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    run(&["init", "-q"]);
    run(&["add", "-f", "."]);
    run(&[
        "-c",
        "user.name=Example",
        "-c",
        "user.email=example@example.invalid",
        "commit",
        "--no-gpg-sign",
        "--quiet",
        "-m",
        "Synthetic plugin",
    ]);
    run(&["rev-parse", "HEAD"])
}

#[test]
fn kit_rejects_forbidden_host_files_broken_links_bad_triggers_and_symlinks() {
    let (_tmp, root) = clone_plugin_to_temp();

    // 1. Forbidden host paths
    for forbidden in FORBIDDEN_HOST_PATHS {
        let target = root.join(forbidden);
        if forbidden.starts_with('.') && !forbidden[1..].contains('.') {
            fs::create_dir_all(&target).unwrap();
        } else {
            fs::write(&target, b"forbidden").unwrap();
        }
        let err = validate_plugin(&root, None).unwrap_err();
        assert!(err.contains("must not contain"), "got: {err}");
        if target.is_dir() {
            fs::remove_dir_all(&target).unwrap();
        } else {
            fs::remove_file(&target).unwrap();
        }
    }

    // 2. Bilingual README cross-links, heading anchors and shared guideline references
    let orig_readme = fs::read(root.join("README.md")).unwrap();
    let broken_zh =
        String::from_utf8_lossy(&orig_readme).replace("README.zh.md", "skills/verify/SKILL.md");
    fs::write(root.join("README.md"), broken_zh.as_bytes()).unwrap();
    assert!(
        validate_plugin(&root, None)
            .unwrap_err()
            .contains("README.zh.md")
    );

    let mut with_missing_anchor = orig_readme.clone();
    with_missing_anchor.extend_from_slice(b"\n[broken](skills/verify/SKILL.md#missing)\n");
    fs::write(root.join("README.md"), &with_missing_anchor).unwrap();
    assert!(
        validate_plugin(&root, None)
            .unwrap_err()
            .contains("missing heading")
    );

    let mut numbered = orig_readme.clone();
    numbered.extend_from_slice(b"\n## 7. Read, then act\n");
    let mut valid_anchor = numbered.clone();
    valid_anchor.extend_from_slice(b"\n[works on GitHub](#7-read-then-act)\n");
    fs::write(root.join("README.md"), &valid_anchor).unwrap();
    validate_plugin(&root, None).expect("GitHub heading anchor should validate");

    let mut invalid_anchor = numbered;
    invalid_anchor.extend_from_slice(b"\n[broken on GitHub](#7.-read,-then-act)\n");
    fs::write(root.join("README.md"), &invalid_anchor).unwrap();
    assert!(
        validate_plugin(&root, None)
            .unwrap_err()
            .contains("missing heading")
    );
    fs::write(root.join("README.md"), &orig_readme).unwrap();

    let impl_path = root.join("skills/implement/SKILL.md");
    let orig_impl = fs::read(&impl_path).unwrap();
    let no_guideline =
        String::from_utf8_lossy(&orig_impl).replace("../../guidelines/", "../verify/references/");
    fs::write(&impl_path, no_guideline.as_bytes()).unwrap();
    assert!(
        validate_plugin(&root, None)
            .unwrap_err()
            .contains("guidelines")
    );
    fs::write(&impl_path, &orig_impl).unwrap();

    let bundle = validate_plugin(&root, None).unwrap();
    assert_eq!(SKILLS.len(), 8);
    for g in GUIDELINES {
        assert!(bundle.contains_key(g));
    }

    // 3. Invalid frontmatter name or unregistered skill directory
    let arch_path = root.join("skills/architect/SKILL.md");
    let orig_arch = fs::read(&arch_path).unwrap();
    let bad_arch = String::from_utf8_lossy(&orig_arch).replace("name: architect", "name: other");
    fs::write(&arch_path, bad_arch.as_bytes()).unwrap();
    assert!(
        validate_plugin(&root, None)
            .unwrap_err()
            .contains("architect")
    );
    fs::write(&arch_path, &orig_arch).unwrap();

    let unreg_dir = root.join("skills/unregistered");
    fs::create_dir_all(&unreg_dir).unwrap();
    fs::write(
        unreg_dir.join("SKILL.md"),
        b"---\nname: unregistered\ndescription: x\n---\n",
    )
    .unwrap();
    assert!(check_checkout(&root).unwrap_err().contains("unregistered"));
    fs::remove_dir_all(&unreg_dir).unwrap();

    // 4. Symlink in place of a plugin file is refused both in worktree and committed tree
    let setup_skill = root.join("skills/project-setup/SKILL.md");
    let moved_host = root.join("skills/project-setup/host.md");
    fs::rename(&setup_skill, &moved_host).unwrap();
    symlink("host.md", &setup_skill).unwrap();
    assert!(
        validate_plugin(&root, None)
            .unwrap_err()
            .contains("regular file")
    );
    commit_temp_repo(&root);
    assert!(
        validate_plugin(&root, Some("HEAD"))
            .unwrap_err()
            .contains("Unexpected entry")
    );
}

#[test]
fn kit_export_is_standalone_reproducible_and_refuses_overwrite() {
    let (_tmp, root) = clone_plugin_to_temp();
    fs::create_dir_all(root.join("records")).unwrap();
    fs::write(root.join("records/product.md"), b"host record only").unwrap();
    fs::write(root.join("CLAUDE.md"), b"# Host instructions\n").unwrap();
    symlink("CLAUDE.md", root.join("AGENTS.md")).unwrap();
    let expected = check_checkout(&root).unwrap();
    let rev = commit_temp_repo(&root);

    // Uncommitted working-tree edit must not leak into HEAD export
    fs::write(
        root.join("skills/whythishappened/SKILL.md"),
        b"uncommitted edit",
    )
    .unwrap();

    let out1 = root.join("openchrono-plugin.zip");
    export_plugin(&root, &out1).expect("export plugin zip");
    let zip1_bytes = fs::read(&out1).unwrap();
    let parsed = parse_zip_archive(&zip1_bytes).expect("parse exported zip");
    assert_eq!(parsed.comment, rev);

    let expected_names: Vec<String> = expected.keys().cloned().collect();
    assert_eq!(parsed.names, expected_names);
    assert_eq!(parsed.entries, expected);
    assert!(!parsed.names.contains(&"AGENTS.md".to_owned()));
    assert!(!parsed.names.contains(&"CLAUDE.md".to_owned()));
    for forbidden in FORBIDDEN_HOST_PATHS {
        assert!(
            !parsed
                .names
                .iter()
                .any(|p| p == forbidden || p.starts_with(&format!("{forbidden}/")))
        );
    }

    for manifest_rel in ["plugin.json", ".claude-plugin/plugin.json"] {
        let v: Value = serde_json::from_slice(&parsed.entries[manifest_rel]).unwrap();
        assert_eq!(v["name"], "openchrono");
    }
    let codex_mp: Value =
        serde_json::from_slice(&parsed.entries["plugins/marketplace.json"]).unwrap();
    assert_eq!(
        codex_mp["plugins"][0]["source"],
        json!({"source": "local", "path": "./"})
    );
    let claude_mp: Value =
        serde_json::from_slice(&parsed.entries[".claude-plugin/marketplace.json"]).unwrap();
    assert_eq!(claude_mp["plugins"][0]["source"], "./");

    let out2 = root.join("second.zip");
    export_plugin(&root, &out2).unwrap();
    assert_eq!(zip1_bytes, fs::read(&out2).unwrap());

    // Refuses to overwrite existing output path
    assert!(export_plugin(&root, &out1).is_err());
}

#[test]
fn verus_subcommand_validates_registry_recipes_and_json_pins() {
    assert_eq!(
        parse_verus_args(&["--list".to_owned()]).unwrap(),
        VerusMode::List
    );
    assert_eq!(
        parse_verus_args(&["--all".to_owned()]).unwrap(),
        VerusMode::All
    );
    assert_eq!(
        parse_verus_args(&["--operation".to_owned(), "verify.openchrono".to_owned()]).unwrap(),
        VerusMode::Operation("verify.openchrono".to_owned())
    );
    assert_eq!(
        parse_verus_args(&["--source".to_owned(), "proof.rs".to_owned()]).unwrap(),
        VerusMode::Source("proof.rs".to_owned())
    );
    assert!(parse_verus_args(&["--source".to_owned(), "-dash.rs".to_owned()]).is_err());
    assert!(parse_verus_args(&["--source".to_owned(), "not_rust.txt".to_owned()]).is_err());

    let ws = workspace_root();
    let ops = load_verus_registry(&ws).expect("workspace Verus registry should validate");
    assert!(
        ops.iter().any(|o| o.name == "verify.openchrono"),
        "expected verify.openchrono in registry"
    );

    let pin = VerusPin {
        version: "0.2026.12.06.d8ac11a".to_owned(),
        commit: "d8ac11accc6e2977d3f2b528d81cca437b47f18f".to_owned(),
    };
    let good_json = json!({
        "verus": {
            "version": "0.2026.12.06.d8ac11a",
            "commit": "d8ac11accc6e2977d3f2b528d81cca437b47f18f",
        },
        "verification-results": {
            "success": true,
            "errors": 0,
            "verified": 119,
            "is-verifying-entire-crate": true,
            "encountered-error": false,
            "encountered-vir-error": false,
        }
    });
    let summary = parse_and_verify_verus_json(
        0,
        &serde_json::to_vec(&good_json).unwrap(),
        "verify.openchrono",
        "crates/openchrono/src/lib.rs",
        Some(&pin),
    )
    .expect("valid Verus JSON should pass");
    assert_eq!(summary["verified"], 119);

    // Non-zero exit, wrong pin, zero verified items or non-entire-crate must fail
    assert!(
        parse_and_verify_verus_json(
            1,
            &serde_json::to_vec(&good_json).unwrap(),
            "verify.openchrono",
            "crates/openchrono/src/lib.rs",
            Some(&pin),
        )
        .is_none()
    );
    let wrong_pin = VerusPin {
        version: "0.2026.01.01.0000000".to_owned(),
        commit: pin.commit.clone(),
    };
    assert!(
        parse_and_verify_verus_json(
            0,
            &serde_json::to_vec(&good_json).unwrap(),
            "verify.openchrono",
            "crates/openchrono/src/lib.rs",
            Some(&wrong_pin),
        )
        .is_none()
    );
    let mut zero_verified = good_json.clone();
    zero_verified["verification-results"]["verified"] = json!(0);
    assert!(
        parse_and_verify_verus_json(
            0,
            &serde_json::to_vec(&zero_verified).unwrap(),
            "verify.openchrono",
            "crates/openchrono/src/lib.rs",
            None,
        )
        .is_none()
    );
}

#[test]
fn rehearse_subcommand_validates_ghcr_digests_builders_and_isolated_compose_models() {
    let valid_img = format!("ghcr.io/chronoai/preview@sha256:{}", "a".repeat(64));
    assert!(matches!(
        parse_rehearse_args(&["--run".to_owned(), "/tmp/cd".to_owned(), valid_img.clone()])
            .unwrap(),
        RehearseMode::Run { .. }
    ));
    for bad_img in [
        "ghcr.io/chronoai/preview:latest",
        "docker.io/library/nginx@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "ghcr.io/@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "ghcr.io//@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "ghcr.io//preview@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "ghcr.io/chronoai/@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "ghcr.io/chronoai//preview@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "ghcr.io/onlyowner@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "ghcr.io/UPPER/app@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "ghcr.io/chronoai/preview@sha256:short",
    ] {
        assert!(
            parse_rehearse_args(&["--run".to_owned(), "/tmp/cd".to_owned(), bad_img.to_owned()])
                .is_err(),
            "expected bad image rejected: {bad_img}"
        );
    }

    let good_builder =
        "Name: default\nDriver: docker\nNodes:\nName: default\nEndpoint: desktop-linux\n";
    assert!(is_integrated_docker_builder(good_builder, "desktop-linux"));
    assert!(!is_integrated_docker_builder(good_builder, "remote-ctx"));
    let container_builder =
        "Name: cloud\nDriver: docker-container\nNodes:\nEndpoint: desktop-linux\n";
    assert!(!is_integrated_docker_builder(
        container_builder,
        "desktop-linux"
    ));

    assert!(is_loopback_port_binding("127.0.0.1:54321\n"));
    assert!(!is_loopback_port_binding("0.0.0.0:54321"));
    assert!(!is_loopback_port_binding("127.0.0.1:"));

    let root = "/opt/chrono-cd";
    let project = "chrono-rehearse-abc";
    let valid_compose = json!({
        "name": project,
        "networks": {
            "default": {
                "name": "chrono-rehearse-abc_default",
                "external": false
            }
        },
        "services": {
            "chrono-cd": {
                "build": { "context": root, "dockerfile": "Dockerfile" },
                "ports": [{ "host_ip": "127.0.0.1", "target": 8080, "published": null }],
                "environment": {
                    "CHRONO_CD_KUBE_BACKEND": "fake",
                    "CHRONO_CD_ATLAS_BACKEND": "fake",
                    "NYXID_BASE_URL": "http://fake-idp:9000",
                    "CHRONO_CD_MONGODB_URI": "mongodb://mongo:27017"
                }
            },
            "fake-idp": {
                "build": { "context": root, "dockerfile": "Dockerfile.fake-idp" },
                "ports": [{ "host_ip": "127.0.0.1", "target": 9000, "published": null }],
                "volumes": [{
                    "type": "bind",
                    "source": "/opt/chrono-cd/dev",
                    "target": "/seed",
                    "read_only": true
                }]
            },
            "mongo": {
                "image": "mongo:7"
            }
        }
    });
    assert!(validate_compose_model(&valid_compose, project, root));

    let mut non_fake = valid_compose.clone();
    non_fake["services"]["chrono-cd"]["environment"]["CHRONO_CD_KUBE_BACKEND"] = json!("real");
    assert!(!validate_compose_model(&non_fake, project, root));

    let mut wildcard_bind = valid_compose.clone();
    wildcard_bind["services"]["chrono-cd"]["ports"][0]["host_ip"] = json!("0.0.0.0");
    assert!(!validate_compose_model(&wildcard_bind, project, root));

    // Full expanded `docker compose config --format json` output of upstream `chrono-cd` recipe passes (#54).
    let full_recipe = json!({
        "name": project,
        "networks": {
            "default": {
                "name": "chrono-rehearse-abc_default",
                "ipam": {}
            }
        },
        "services": {
            "chrono-cd": {
                "command": ["-target=legacy-server"],
                "entrypoint": null,
                "environment": {
                    "CHRONO_CD_ATLAS_BACKEND": "fake",
                    "CHRONO_CD_BASE_DOMAIN": "apps.localtest.me",
                    "CHRONO_CD_IDENTITY_AUDIENCE": "http://localhost:8080",
                    "CHRONO_CD_KUBE_BACKEND": "fake",
                    "CHRONO_CD_LISTEN_ADDR": ":8080",
                    "CHRONO_CD_LOG_LEVEL": "debug",
                    "CHRONO_CD_METRICS_ADDR": ":9090",
                    "CHRONO_CD_MONGODB_URI": "mongodb://mongo:27017",
                    "CHRONO_CD_TARGET": "legacy-server",
                    "NYXID_BASE_URL": "http://fake-idp:9000"
                },
                "networks": { "default": null },
                "build": {
                    "context": root,
                    "dockerfile": "Dockerfile",
                    "args": { "VERSION": "dev" }
                },
                "depends_on": {
                    "fake-idp": { "condition": "service_started", "required": true },
                    "mongo": { "condition": "service_healthy", "required": true }
                },
                "ports": [{
                    "mode": "ingress",
                    "host_ip": "127.0.0.1",
                    "target": 8080,
                    "protocol": "tcp"
                }]
            },
            "fake-idp": {
                "command": null,
                "entrypoint": null,
                "environment": {
                    "IDP_FAKE_ISSUER": "http://fake-idp:9000",
                    "IDP_FAKE_LISTEN": ":9000",
                    "IDP_FAKE_SEED": "/seed/idp-seed.json"
                },
                "networks": { "default": null },
                "volumes": [{
                    "type": "bind",
                    "source": "/opt/chrono-cd/dev",
                    "target": "/seed",
                    "read_only": true,
                    "bind": {}
                }],
                "build": {
                    "context": root,
                    "dockerfile": "Dockerfile.fake-idp"
                },
                "ports": [{
                    "mode": "ingress",
                    "host_ip": "127.0.0.1",
                    "target": 9000,
                    "protocol": "tcp"
                }]
            },
            "mongo": {
                "command": ["mongod", "--replSet", "dev", "--bind_ip_all"],
                "entrypoint": null,
                "image": "mongo:8.0",
                "networks": { "default": null },
                "healthcheck": {
                    "test": ["CMD", "mongosh", "--quiet", "--eval", "db.hello()"],
                    "timeout": "5s",
                    "interval": "3s",
                    "retries": 20
                }
            }
        }
    });
    check_compose_model(&full_recipe, project, root)
        .expect("real expanded chrono-cd recipe must pass");

    // Issue #54 point 1: every unknown or dangerous Compose key must be refused by name, and
    // MongoDB tags containing `/` (host:port registry interpretation) must be refused.
    for (svc, key, bad_val, expected_key_path) in [
        (
            "chrono-cd",
            "external_links",
            json!(["prod-mongo:mongo"]),
            "services.chrono-cd.external_links",
        ),
        (
            "chrono-cd",
            "extra_hosts",
            json!(["mongo:192.0.2.1"]),
            "services.chrono-cd.extra_hosts",
        ),
        (
            "mongo",
            "volumes_from",
            json!(["container:other"]),
            "services.mongo.volumes_from",
        ),
        ("mongo", "pid", json!("host"), "services.mongo.pid"),
        (
            "chrono-cd",
            "cap_add",
            json!(["ALL"]),
            "services.chrono-cd.cap_add",
        ),
        (
            "chrono-cd",
            "devices",
            json!(["/dev/mem:/dev/mem"]),
            "services.chrono-cd.devices",
        ),
        (
            "chrono-cd",
            "env_file",
            json!([".env.prod"]),
            "services.chrono-cd.env_file",
        ),
        (
            "chrono-cd",
            "command",
            json!(["custom-cmd", "--flag"]),
            "services.chrono-cd.command",
        ),
        (
            "chrono-cd",
            "entrypoint",
            json!(["custom-entrypoint"]),
            "services.chrono-cd.entrypoint",
        ),
        (
            "fake-idp",
            "extra_hosts",
            json!(["api:192.0.2.2"]),
            "services.fake-idp.extra_hosts",
        ),
    ] {
        let mut tampered = full_recipe.clone();
        tampered["services"][svc][key] = bad_val;
        let err = check_compose_model(&tampered, project, root)
            .expect_err(&format!("{svc}.{key} must be refused"));
        assert!(
            err.contains(expected_key_path),
            "expected '{expected_key_path}' named in error, got: {err}"
        );
    }

    let mut mongo_slash = full_recipe;
    mongo_slash["services"]["mongo"]["image"] = json!("mongo:5000/example/other:1");
    assert!(
        check_compose_model(&mongo_slash, project, root).is_err(),
        "MongoDB image with slash (registry host:port) must be refused"
    );
}

#[test]
fn single_field_compose_model_mutations_are_all_refused_issue_13() {
    let root = "/opt/chrono-cd";
    let project = "chrono-rehearse-abc";
    let valid_compose = json!({
        "name": project,
        "networks": {
            "default": {
                "name": "chrono-rehearse-abc_default",
                "external": false
            }
        },
        "services": {
            "chrono-cd": {
                "build": { "context": root, "dockerfile": "Dockerfile" },
                "ports": [{ "host_ip": "127.0.0.1", "target": 8080, "published": null }],
                "environment": {
                    "CHRONO_CD_KUBE_BACKEND": "fake",
                    "CHRONO_CD_ATLAS_BACKEND": "fake",
                    "NYXID_BASE_URL": "http://fake-idp:9000",
                    "CHRONO_CD_MONGODB_URI": "mongodb://mongo:27017"
                }
            },
            "fake-idp": {
                "build": { "context": root, "dockerfile": "Dockerfile.fake-idp" },
                "ports": [{ "host_ip": "127.0.0.1", "target": 9000, "published": null }],
                "volumes": [{
                    "type": "bind",
                    "source": "/opt/chrono-cd/dev",
                    "target": "/seed",
                    "read_only": true
                }]
            },
            "mongo": {
                "image": "mongo:7"
            }
        }
    });
    assert!(validate_compose_model(&valid_compose, project, root));

    type ComposeMutator = (&'static str, Box<dyn Fn(&mut Value)>);
    let mutations: Vec<ComposeMutator> = vec![
        ("top_not_object", Box::new(|m| *m = json!([]))),
        (
            "project_name",
            Box::new(|m| m["name"] = json!("other-project")),
        ),
        (
            "top_volumes_nonempty",
            Box::new(|m| m["volumes"] = json!({"named": {}})),
        ),
        (
            "top_volumes_non_object",
            Box::new(|m| m["volumes"] = json!([])),
        ),
        ("networks_empty", Box::new(|m| m["networks"] = json!({}))),
        (
            "networks_extra",
            Box::new(|m| {
                m["networks"]["extra"] = json!({"name": "extra", "external": false});
            }),
        ),
        (
            "network_external_true",
            Box::new(|m| m["networks"]["default"]["external"] = json!(true)),
        ),
        (
            "network_external_string",
            Box::new(|m| m["networks"]["default"]["external"] = json!("true")),
        ),
        (
            "network_name_mismatch",
            Box::new(|m| m["networks"]["default"]["name"] = json!("bridge")),
        ),
        (
            "services_extra_redis",
            Box::new(|m| m["services"]["redis"] = json!({"image": "redis:7"})),
        ),
        (
            "services_missing_mongo",
            Box::new(|m| {
                m["services"].as_object_mut().unwrap().remove("mongo");
            }),
        ),
        (
            "cd_build_context",
            Box::new(|m| m["services"]["chrono-cd"]["build"]["context"] = json!("/tmp/other")),
        ),
        (
            "cd_build_dockerfile",
            Box::new(|m| {
                m["services"]["chrono-cd"]["build"]["dockerfile"] = json!("Dockerfile.prod")
            }),
        ),
        (
            "cd_prebuilt_image",
            Box::new(|m| m["services"]["chrono-cd"]["image"] = json!("prebuilt:latest")),
        ),
        (
            "idp_build_context",
            Box::new(|m| m["services"]["fake-idp"]["build"]["context"] = json!("/tmp/other")),
        ),
        (
            "idp_build_dockerfile",
            Box::new(|m| m["services"]["fake-idp"]["build"]["dockerfile"] = json!("Dockerfile")),
        ),
        (
            "idp_prebuilt_image",
            Box::new(|m| m["services"]["fake-idp"]["image"] = json!("prebuilt:latest")),
        ),
        (
            "mongo_has_build",
            Box::new(|m| m["services"]["mongo"]["build"] = json!({"context": "/opt/chrono-cd"})),
        ),
        (
            "mongo_wrong_image",
            Box::new(|m| m["services"]["mongo"]["image"] = json!("postgres:16")),
        ),
        (
            "cd_privileged_true",
            Box::new(|m| m["services"]["chrono-cd"]["privileged"] = json!(true)),
        ),
        (
            "idp_privileged_true",
            Box::new(|m| m["services"]["fake-idp"]["privileged"] = json!(true)),
        ),
        (
            "mongo_privileged_true",
            Box::new(|m| m["services"]["mongo"]["privileged"] = json!(true)),
        ),
        (
            "cd_network_mode_host",
            Box::new(|m| m["services"]["chrono-cd"]["network_mode"] = json!("host")),
        ),
        (
            "idp_network_mode_host",
            Box::new(|m| m["services"]["fake-idp"]["network_mode"] = json!("host")),
        ),
        (
            "mongo_network_mode_bridge",
            Box::new(|m| m["services"]["mongo"]["network_mode"] = json!("bridge")),
        ),
        (
            "cd_container_name",
            Box::new(|m| m["services"]["chrono-cd"]["container_name"] = json!("fixed-cd")),
        ),
        (
            "cd_secrets",
            Box::new(|m| m["services"]["chrono-cd"]["secrets"] = json!(["secret"])),
        ),
        (
            "cd_configs",
            Box::new(|m| m["services"]["chrono-cd"]["configs"] = json!(["cfg"])),
        ),
        (
            "cd_extra_volume",
            Box::new(|m| {
                m["services"]["chrono-cd"]["volumes"] = json!([{
                    "type": "bind",
                    "source": "/var/run/docker.sock",
                    "target": "/var/run/docker.sock",
                    "read_only": true
                }]);
            }),
        ),
        (
            "idp_volumes_not_array",
            Box::new(|m| m["services"]["fake-idp"]["volumes"] = json!({})),
        ),
        (
            "mongo_volumes_not_array",
            Box::new(|m| m["services"]["mongo"]["volumes"] = json!({})),
        ),
        (
            "idp_volumes_empty",
            Box::new(|m| m["services"]["fake-idp"]["volumes"] = json!([])),
        ),
        (
            "mongo_extra_port",
            Box::new(|m| {
                m["services"]["mongo"]["ports"] =
                    json!([{"host_ip": "127.0.0.1", "target": 27017, "published": null}]);
            }),
        ),
        (
            "cd_ports_not_array",
            Box::new(|m| m["services"]["chrono-cd"]["ports"] = json!({})),
        ),
        (
            "mongo_ports_not_array",
            Box::new(|m| m["services"]["mongo"]["ports"] = json!({})),
        ),
        (
            "cd_port_non_loopback",
            Box::new(|m| m["services"]["chrono-cd"]["ports"][0]["host_ip"] = json!("0.0.0.0")),
        ),
        (
            "idp_port_non_loopback",
            Box::new(|m| m["services"]["fake-idp"]["ports"][0]["host_ip"] = json!("::")),
        ),
        (
            "cd_port_fixed_published",
            Box::new(|m| m["services"]["chrono-cd"]["ports"][0]["published"] = json!("8080")),
        ),
        (
            "idp_port_fixed_published",
            Box::new(|m| m["services"]["fake-idp"]["ports"][0]["published"] = json!(9000)),
        ),
        (
            "seed_volume_wrong_target",
            Box::new(|m| m["services"]["fake-idp"]["volumes"][0]["target"] = json!("/data")),
        ),
        (
            "seed_volume_wrong_type",
            Box::new(|m| m["services"]["fake-idp"]["volumes"][0]["type"] = json!("volume")),
        ),
        (
            "seed_volume_wrong_source",
            Box::new(|m| m["services"]["fake-idp"]["volumes"][0]["source"] = json!("/etc")),
        ),
        (
            "seed_volume_not_read_only",
            Box::new(|m| m["services"]["fake-idp"]["volumes"][0]["read_only"] = json!(false)),
        ),
        (
            "seed_volume_read_only_missing",
            Box::new(|m| {
                m["services"]["fake-idp"]["volumes"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("read_only");
            }),
        ),
        (
            "idp_port_wrong_target",
            Box::new(|m| m["services"]["fake-idp"]["ports"][0]["target"] = json!(9001)),
        ),
        (
            "cd_port_wrong_target",
            Box::new(|m| m["services"]["chrono-cd"]["ports"][0]["target"] = json!(8081)),
        ),
        (
            "env_kube_backend_not_fake",
            Box::new(|m| {
                m["services"]["chrono-cd"]["environment"]["CHRONO_CD_KUBE_BACKEND"] = json!("real")
            }),
        ),
        (
            "env_atlas_backend_not_fake",
            Box::new(|m| {
                m["services"]["chrono-cd"]["environment"]["CHRONO_CD_ATLAS_BACKEND"] = json!("real")
            }),
        ),
        (
            "env_nyxid_url_not_fake_idp",
            Box::new(|m| {
                m["services"]["chrono-cd"]["environment"]["NYXID_BASE_URL"] =
                    json!("https://api.nyxid.ai")
            }),
        ),
        (
            "env_mongodb_uri_not_local_mongo",
            Box::new(|m| {
                m["services"]["chrono-cd"]["environment"]["CHRONO_CD_MONGODB_URI"] =
                    json!("mongodb://external:27017")
            }),
        ),
    ];

    for (name, mutate_fn) in &mutations {
        let mut candidate = valid_compose.clone();
        mutate_fn(&mut candidate);
        assert!(
            !validate_compose_model(&candidate, project, root),
            "single-field Compose mutation '{name}' was NOT refused!"
        );
    }
}

fn install_standin(dst: &Path, cfg: Value) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let _ = fs::remove_file(dst);
    let src_exe = env!("CARGO_BIN_EXE_test_standin");
    if fs::hard_link(src_exe, dst).is_err() {
        assert!(
            Command::new("cp")
                .args([src_exe, dst.to_str().unwrap()])
                .status()
                .unwrap()
                .success()
        );
    }
    fs::set_permissions(dst, fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg_os = dst.as_os_str().to_os_string();
    cfg_os.push(".standin.json");
    fs::write(PathBuf::from(cfg_os), serde_json::to_vec(&cfg).unwrap()).unwrap();
}

fn ensure_openchrono_built_for_subcommands() -> PathBuf {
    openchrono_tests::openchrono_test_binary().to_path_buf()
}

#[test]
fn verus_all_preserves_each_proofs_evidence_cleans_rlibs_and_uses_0700_mode_issue_29() {
    use openchrono::gates::copy_workspace;
    use std::os::unix::fs::PermissionsExt;

    let bin = ensure_openchrono_built_for_subcommands();
    let sample_src = workspace_root().join("skills/verify/examples/chrono-harness-backend");
    let tmp = tempfile::tempdir().unwrap();
    let sample_copy = tmp.path().join("sample");
    copy_workspace(&sample_src, &sample_copy).unwrap();

    let fake_bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&fake_bin_dir).unwrap();
    let fake_verus = fake_bin_dir.join("verus");
    install_standin(&fake_verus, json!({"kind": "verus_all_stub"}));

    let orig_path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{orig_path}", fake_bin_dir.display());
    let out = Command::new(&bin)
        .args(["verus", "--all"])
        .current_dir(&sample_copy)
        .env("PATH", new_path)
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(1), "verus --all must exit 1");
    let stderr_txt = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr_txt.contains("verify.policy.json") && stderr_txt.contains("verify.policy.stderr"),
        "expected per-operation filenames in stderr, got:\n{stderr_txt}"
    );

    let stage_line = stderr_txt
        .lines()
        .find_map(|l| l.strip_prefix("Local evidence: "))
        .expect("Local evidence path line");
    let stage = PathBuf::from(stage_line.trim());
    assert!(stage.is_dir(), "expected evidence dir {}", stage.display());

    let mode = fs::metadata(&stage).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o700,
        "verus evidence directory must have mode 0700, got {mode:o}"
    );

    // First proof (`verify.policy`) failure evidence MUST NOT be overwritten by second proof
    let policy_json: Value =
        serde_json::from_slice(&fs::read(stage.join("verify.policy.json")).unwrap()).unwrap();
    assert_eq!(policy_json["verification-results"]["success"], false);
    assert_eq!(policy_json["verification-results"]["errors"], 1);
    assert!(
        fs::read_to_string(stage.join("verify.policy.stderr"))
            .unwrap()
            .contains("postcondition not satisfied in reserve_units")
    );
    assert_eq!(
        fs::read_to_string(stage.join("verify.policy.exit")).unwrap(),
        "1\n"
    );

    // Second proof (`verify.adapter-receipt`) has its own separate files
    let adapter_json: Value =
        serde_json::from_slice(&fs::read(stage.join("verify.adapter-receipt.json")).unwrap())
            .unwrap();
    assert_eq!(adapter_json["verification-results"]["success"], true);
    assert_eq!(
        fs::read_to_string(stage.join("verify.adapter-receipt.exit")).unwrap(),
        "0\n"
    );

    // Temporary .rlib and .rlib.d artifacts for both operations must be deleted
    for leftover in [
        "verify.policy.rlib",
        "verify.policy.rlib.d",
        "verify.adapter-receipt.rlib",
        "verify.adapter-receipt.rlib.d",
    ] {
        assert!(
            !stage.join(leftover).exists(),
            "temporary compiler output {leftover} was not deleted"
        );
    }

    let _ = fs::remove_dir_all(&stage);
}

#[test]
fn rehearse_reports_docker_stderr_fails_on_down_failure_and_uses_0700_mode_issue_29() {
    use std::os::unix::fs::PermissionsExt;

    let bin = ensure_openchrono_built_for_subcommands();
    let tmp = tempfile::tempdir().unwrap();
    let cd_dir = tmp.path().join("chrono-cd");
    fs::create_dir_all(cd_dir.join("dev")).unwrap();
    fs::write(cd_dir.join("docker-compose.yml"), "services: {}\n").unwrap();
    fs::write(cd_dir.join("dev/idp-seed.json"), "{}\n").unwrap();
    let cd_canon = cd_dir.canonicalize().unwrap();

    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let fake_docker = bin_dir.join("docker");
    let fake_curl = bin_dir.join("curl");

    install_standin(
        &fake_docker,
        json!({
            "kind": "rehearse_docker",
            "cd_root": cd_canon.to_str().unwrap()
        }),
    );

    let patch_count_file = tmp.path().join("patch_count");
    let get_app_count_file = tmp.path().join("get_app_count");
    let image = format!("ghcr.io/chronoai/preview@sha256:{}", "a".repeat(64));
    let digest_part = format!("sha256:{}", "a".repeat(64));

    install_standin(
        &fake_curl,
        json!({
            "kind": "rehearse_curl",
            "state_dir": tmp.path().to_str().unwrap(),
            "get_file": get_app_count_file.to_str().unwrap(),
            "patch_file": patch_count_file.to_str().unwrap(),
            "image": image,
            "digest": digest_part
        }),
    );

    let orig_path = std::env::var("PATH").unwrap_or_default();
    let test_path = format!("{}:{orig_path}", bin_dir.display());

    // 1. Failing `docker compose up` reports Docker's stderr, saves it in 0700 evidence dir, and exits 2
    let up_fail = Command::new(&bin)
        .args(["rehearse", "--run", cd_canon.to_str().unwrap(), &image])
        .env("PATH", &test_path)
        .env("FAKE_DOCKER_FAIL", "up")
        .env_remove("DOCKER_HOST")
        .env_remove("BUILDX_BUILDER")
        .output()
        .unwrap();
    assert_eq!(up_fail.status.code(), Some(2));
    let up_stderr = String::from_utf8_lossy(&up_fail.stderr);
    assert!(
        up_stderr.contains("failed to solve: base image not found"),
        "expected Docker failure message in stderr, got:\n{up_stderr}"
    );
    let stage1 = PathBuf::from(
        up_stderr
            .lines()
            .find_map(|l| l.split("evidence: ").nth(1))
            .expect("rehearsal evidence path")
            .trim(),
    );
    assert_eq!(
        fs::metadata(&stage1).unwrap().permissions().mode() & 0o777,
        0o700,
        "rehearse evidence directory must have mode 0700"
    );
    assert!(
        fs::read_to_string(stage1.join("compose-up.stderr"))
            .unwrap()
            .contains("failed to solve: base image not found")
    );
    let _ = fs::remove_dir_all(&stage1);

    // 2. Failing `docker compose down` at the end of rehearsal MUST return exit 2 (not 0!) and surface Docker's message
    let down_fail = Command::new(&bin)
        .args(["rehearse", "--run", cd_canon.to_str().unwrap(), &image])
        .env("PATH", &test_path)
        .env("FAKE_DOCKER_FAIL", "down")
        .env_remove("DOCKER_HOST")
        .env_remove("BUILDX_BUILDER")
        .output()
        .unwrap();
    assert_eq!(
        down_fail.status.code(),
        Some(2),
        "failed docker compose down must exit 2, stdout={}, stderr={}",
        String::from_utf8_lossy(&down_fail.stdout),
        String::from_utf8_lossy(&down_fail.stderr)
    );
    let down_stderr = String::from_utf8_lossy(&down_fail.stderr);
    assert!(
        down_stderr.contains("volume in use") && down_stderr.contains("compose-down.stderr"),
        "expected Docker down error and evidence file in stderr, got:\n{down_stderr}"
    );
    let stage2 = PathBuf::from(
        down_stderr
            .lines()
            .find_map(|l| l.split("evidence: ").nth(1))
            .expect("rehearsal evidence path")
            .trim(),
    );
    assert!(
        fs::read_to_string(stage2.join("compose-down.stderr"))
            .unwrap()
            .contains("volume in use")
    );
    let _ = fs::remove_dir_all(&stage2);

    // 3. When BOTH `up` and `down` fail, stderr contains BOTH errors and the manual `docker compose … down` command
    let both_fail = Command::new(&bin)
        .args(["rehearse", "--run", cd_canon.to_str().unwrap(), &image])
        .env("PATH", &test_path)
        .env("FAKE_DOCKER_FAIL", "both")
        .env_remove("DOCKER_HOST")
        .env_remove("BUILDX_BUILDER")
        .output()
        .unwrap();
    assert_eq!(both_fail.status.code(), Some(2));
    let both_stderr = String::from_utf8_lossy(&both_fail.stderr);
    assert!(
        both_stderr.contains("failed to solve: base image not found")
            && both_stderr.contains("volume in use")
            && both_stderr.contains("Run manual cleanup:")
            && both_stderr.contains("down --volumes --rmi local"),
        "expected both up and down errors plus manual cleanup command, got:\n{both_stderr}"
    );
    if let Some(s3) = both_stderr
        .lines()
        .find_map(|l| l.split("evidence: ").nth(1))
    {
        let _ = fs::remove_dir_all(s3.trim());
    }

    // 4. After SIGINT and SIGTERM during `docker compose up`, `docker compose down` runs to its end
    for (sig_flag, expected_code) in [("-INT", 130), ("-TERM", 143)] {
        let up_ready = tmp
            .path()
            .join(format!("up_ready{}", sig_flag.replace('-', "_")));
        let down_done = tmp
            .path()
            .join(format!("down_done{}", sig_flag.replace('-', "_")));
        let _ = fs::remove_file(&up_ready);
        let _ = fs::remove_file(&down_done);

        let child = Command::new(&bin)
            .args(["rehearse", "--run", cd_canon.to_str().unwrap(), &image])
            .env("PATH", &test_path)
            .env("FAKE_DOCKER_UP_READY", &up_ready)
            .env("FAKE_DOCKER_DOWN_DONE", &down_done)
            .env_remove("FAKE_DOCKER_FAIL")
            .env_remove("DOCKER_HOST")
            .env_remove("BUILDX_BUILDER")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let child_pid = child.id();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !up_ready.is_file() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            up_ready.is_file(),
            "docker compose up should have started before {sig_flag}"
        );

        let kill_st = Command::new("/bin/kill")
            .args([sig_flag, &child_pid.to_string()])
            .status()
            .unwrap();
        assert!(kill_st.success());

        let sig_out = child.wait_with_output().unwrap();
        assert_eq!(
            sig_out.status.code(),
            Some(expected_code),
            "expected exit {expected_code} for {sig_flag}, stderr={}",
            String::from_utf8_lossy(&sig_out.stderr)
        );
        assert!(
            down_done.is_file()
                && fs::read_to_string(&down_done)
                    .unwrap()
                    .starts_with("down_completed:chrono-rehearse-"),
            "docker compose down must run to completion after {sig_flag} during up"
        );
        let sig_stderr = String::from_utf8_lossy(&sig_out.stderr);
        if let Some(st_dir) = sig_stderr
            .lines()
            .find_map(|l| l.split("evidence: ").nth(1))
        {
            let _ = fs::remove_dir_all(st_dir.trim());
        }
    }
}

#[test]
fn third_party_licenses_match_lockfiles_for_both_platforms_and_refuse_drift_issue_31() {
    let ws = workspace_root();
    let expected = resolve_locked_third_party_licenses(&ws).expect("resolve locked packages");

    // 1. Committed THIRD_PARTY_LICENSES.md must match lockfiles across linux-x86_64 and macos-aarch64
    let verified_count = verify_checkout_licenses(&ws)
        .expect("committed THIRD_PARTY_LICENSES.md must match lockfiles");
    assert_eq!(verified_count, expected.len());

    let committed_md = fs::read_to_string(ws.join("THIRD_PARTY_LICENSES.md")).unwrap();
    let canonical_md = format_third_party_licenses_markdown(&expected).unwrap();
    assert_eq!(
        committed_md, canonical_md,
        "THIRD_PARTY_LICENSES.md must equal canonical `openchrono kit licenses --write` output"
    );

    // The negative cases below use a fixed synthetic inventory so dependency updates never break them.
    let expected: std::collections::BTreeMap<(String, String), Option<String>> = [
        ("alpha-pkg", "1.0.0"),
        ("beta-pkg", "0.2.0"),
        ("gamma-pkg", "2.0.0"),
        ("gamma-pkg", "3.0.0"),
    ]
    .into_iter()
    .map(|(name, version)| {
        (
            (name.to_owned(), version.to_owned()),
            Some("Apache-2.0 OR MIT".to_owned()),
        )
    })
    .collect();
    let canonical_md = format_third_party_licenses_markdown(&expected).unwrap();
    verify_third_party_licenses_markdown(&expected, &canonical_md).unwrap();

    // 2. Missing a used package (or merging two versions onto one row) must fail
    let missing_beta = canonical_md
        .lines()
        .filter(|l| !l.starts_with("| `beta-pkg` |"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let err_missing = verify_third_party_licenses_markdown(&expected, &missing_beta).unwrap_err();
    assert!(
        err_missing.contains("used, not listed: beta-pkg 0.2.0"),
        "got: {err_missing}"
    );

    // 3. Extra unused package in the table must fail
    let extra_pkg = format!("{canonical_md}| `delta-pkg` | `0.1.0` | `MIT` |\n");
    let err_extra = verify_third_party_licenses_markdown(&expected, &extra_pkg).unwrap_err();
    assert!(
        err_extra.contains("listed, not used: delta-pkg 0.1.0") || err_extra.contains("unsorted"),
        "got: {err_extra}"
    );
    let extra_sorted = format!("{canonical_md}| `zzz-unused` | `0.1.0` | `MIT` |\n");
    let err_extra_sorted =
        verify_third_party_licenses_markdown(&expected, &extra_sorted).unwrap_err();
    assert!(
        err_extra_sorted.contains("listed, not used: zzz-unused 0.1.0"),
        "got: {err_extra_sorted}"
    );

    // 4. Stale version or mismatched license must fail
    let stale_beta = canonical_md.replace("| `beta-pkg` | `0.2.0` |", "| `beta-pkg` | `0.1.9` |");
    let err_stale = verify_third_party_licenses_markdown(&expected, &stale_beta).unwrap_err();
    assert!(
        err_stale.contains("used, not listed: beta-pkg 0.2.0")
            && err_stale.contains("listed, not used: beta-pkg 0.1.9"),
        "got: {err_stale}"
    );

    let bad_lic = canonical_md.replace(
        "| `beta-pkg` | `0.2.0` | `Apache-2.0 OR MIT` |",
        "| `beta-pkg` | `0.2.0` | `GPL-3.0-only` |",
    );
    let err_lic = verify_third_party_licenses_markdown(&expected, &bad_lic).unwrap_err();
    assert!(
        err_lic.contains("license mismatch: beta-pkg 0.2.0"),
        "got: {err_lic}"
    );

    // 5. Malformed, duplicate, unsorted, empty-lockfile or headerless license tables must fail (#31, #34)
    let merged_row = canonical_md.replace(
        "| `gamma-pkg` | `2.0.0` | `Apache-2.0 OR MIT` |",
        "| `gamma-pkg` | `2.0.0`, `3.0.0` | `Apache-2.0 OR MIT` |",
    );
    assert!(
        verify_third_party_licenses_markdown(&expected, &merged_row)
            .unwrap_err()
            .contains("malformed table row")
    );

    // Adjacent duplicate row (`duplicate_table_rows == 1` while `unsorted_table_rows == 0`,
    // `missing == 0`, `extra == 0`, `mismatched == 0`).
    let dup_row_md = canonical_md.replace(
        "| `beta-pkg` | `0.2.0` | `Apache-2.0 OR MIT` |\n",
        "| `beta-pkg` | `0.2.0` | `Apache-2.0 OR MIT` |\n| `beta-pkg` | `0.2.0` | `Apache-2.0 OR MIT` |\n",
    );
    let err_dup_row = verify_third_party_licenses_markdown(&expected, &dup_row_md).unwrap_err();
    assert!(
        err_dup_row.contains("duplicate crate row `beta-pkg 0.2.0`"),
        "got: {err_dup_row}"
    );

    // Swapped adjacent rows (`unsorted_table_rows == 1` while `duplicate_table_rows == 0`,
    // `missing == 0`, `extra == 0`, `mismatched == 0`).
    let unsorted_md = canonical_md.replace(
        "| `gamma-pkg` | `2.0.0` | `Apache-2.0 OR MIT` |\n| `gamma-pkg` | `3.0.0` | `Apache-2.0 OR MIT` |\n",
        "| `gamma-pkg` | `3.0.0` | `Apache-2.0 OR MIT` |\n| `gamma-pkg` | `2.0.0` | `Apache-2.0 OR MIT` |\n",
    );
    let err_unsorted = verify_third_party_licenses_markdown(&expected, &unsorted_md).unwrap_err();
    assert!(
        err_unsorted.contains("unsorted row `gamma-pkg 2.0.0` after `gamma-pkg 3.0.0`"),
        "got: {err_unsorted}"
    );

    // Empty resolved lockfile package set (`resolved_packages_nonempty == false` sole failing fact).
    let empty_expected = std::collections::BTreeMap::new();
    let err_empty_pkgs = verify_third_party_licenses_markdown(
        &empty_expected,
        "| Crate | Version | License(s) |\n| --- | --- | --- |\n",
    )
    .unwrap_err();
    assert!(
        err_empty_pkgs.contains("No third-party packages resolved"),
        "got: {err_empty_pkgs}"
    );

    // Missing table header (`table_header_present == false`; implied by `missing_packages > 0`
    // whenever `expected` is non-empty, and returns the missing-table diagnostic).
    let err_no_hdr =
        verify_third_party_licenses_markdown(&expected, "# Third-Party Licenses\n").unwrap_err();
    assert!(
        err_no_hdr.contains("missing or malformed license table"),
        "got: {err_no_hdr}"
    );

    // 6. CLI `openchrono kit licenses --root <ws>` exits 0
    let cli_ok = Command::new(ensure_openchrono_built_for_subcommands())
        .args(["kit", "licenses", "--root", ws.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        cli_ok.status.success(),
        "CLI kit licenses failed: {}",
        String::from_utf8_lossy(&cli_ok.stderr)
    );
}

fn verify_workflow_yaml_no_shell_branches_or_loops(label: &str, text: &str) -> Result<(), String> {
    let strip_yaml_inline_comment = |raw: &str| -> String {
        let mut in_single = false;
        let mut in_double = false;
        let mut escaped = false;
        let mut prev_ws = true;
        for (byte_idx, ch) in raw.char_indices() {
            if in_single {
                if ch == '\'' {
                    in_single = false;
                }
                prev_ws = false;
                continue;
            }
            if in_double {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_double = false;
                }
                prev_ws = false;
                continue;
            }
            match ch {
                '\'' => {
                    in_single = true;
                    prev_ws = false;
                }
                '"' => {
                    in_double = true;
                    prev_ws = false;
                }
                '#' if prev_ws => {
                    return raw[..byte_idx].trim().to_owned();
                }
                c if c.is_whitespace() => {
                    prev_ws = true;
                }
                _ => {
                    prev_ws = false;
                }
            }
        }
        raw.trim().to_owned()
    };

    let has_shell_branch_or_loop_keyword = |raw_stmt: &str| -> bool {
        let mut segments: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut in_sq = false;
        let mut in_dq = false;
        let mut esc = false;
        let mut prev_ws = true;
        for ch in raw_stmt.chars() {
            if in_sq {
                if ch == '\'' {
                    in_sq = false;
                }
                cur.push(ch);
                prev_ws = false;
                continue;
            }
            if in_dq {
                if esc {
                    esc = false;
                } else if ch == '\\' {
                    esc = true;
                } else if ch == '"' {
                    in_dq = false;
                }
                cur.push(ch);
                prev_ws = false;
                continue;
            }
            if esc {
                esc = false;
                cur.push(ch);
                prev_ws = false;
                continue;
            }
            match ch {
                '\\' => {
                    esc = true;
                    cur.push(ch);
                    prev_ws = false;
                }
                '\'' => {
                    in_sq = true;
                    cur.push(ch);
                    prev_ws = false;
                }
                '"' => {
                    in_dq = true;
                    cur.push(ch);
                    prev_ws = false;
                }
                '#' if prev_ws => break,
                ';' | '|' | '&' | '(' | ')' | '{' | '}' => {
                    if !cur.trim().is_empty() {
                        segments.push(std::mem::take(&mut cur));
                    } else {
                        cur.clear();
                    }
                    prev_ws = true;
                }
                c => {
                    cur.push(c);
                    prev_ws = c.is_whitespace();
                }
            }
        }
        if !cur.trim().is_empty() {
            segments.push(cur);
        }
        for seg in &segments {
            let mut words = seg.split_whitespace().peekable();
            while let Some(&w) = words.peek() {
                if matches!(
                    w,
                    "if" | "elif" | "else" | "fi" | "case" | "esac" | "for" | "while" | "until"
                ) {
                    return true;
                }
                if w == "!" || w == "then" || w == "do" {
                    words.next();
                    continue;
                }
                let is_env_assign = w.split_once('=').is_some_and(|(lhs, _)| {
                    !lhs.is_empty()
                        && lhs
                            .bytes()
                            .next()
                            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                        && lhs.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                });
                if is_env_assign {
                    words.next();
                    continue;
                }
                break;
            }
        }
        false
    };

    let lines: Vec<&str> = text.lines().collect();
    let mut idx = 0usize;
    while idx < lines.len() {
        let line = lines[idx];
        let trimmed = line.trim_start();
        let leading_indent = line.len() - trimmed.len();
        let after_run_opt = if let Some(rest) = trimmed.strip_prefix("run:") {
            Some((leading_indent, rest))
        } else if let Some(after_dash) = trimmed.strip_prefix('-') {
            let after_dash_trim = after_dash.trim_start();
            if after_dash.len() > after_dash_trim.len() {
                after_dash_trim
                    .strip_prefix("run:")
                    .map(|rest| (leading_indent, rest))
            } else {
                None
            }
        } else {
            None
        };

        if let Some((parent_indent, after_run)) = after_run_opt {
            let unquote_yaml_inline = |raw: &str| -> String {
                let s = raw.trim();
                if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
                    return s[1..s.len() - 1].replace("''", "'");
                }
                if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
                    let mut out = String::with_capacity(s.len() - 2);
                    let mut chars = s[1..s.len() - 1].chars();
                    while let Some(c) = chars.next() {
                        if c == '\\' {
                            if let Some(next_c) = chars.next() {
                                out.push(next_c);
                            }
                        } else {
                            out.push(c);
                        }
                    }
                    return out;
                }
                s.to_owned()
            };

            let inline_no_comment = strip_yaml_inline_comment(after_run);
            let inline = inline_no_comment.as_str();
            let is_block_scalar = (inline.starts_with('|') || inline.starts_with('>'))
                && inline[1..]
                    .chars()
                    .all(|c| c == '+' || c == '-' || c.is_ascii_digit());
            let mut block_lines: Vec<String> = Vec::new();
            if !is_block_scalar && !inline.is_empty() {
                block_lines.push(unquote_yaml_inline(inline));
                idx += 1;
            } else {
                idx += 1;
                let mut content_indent: Option<usize> = None;
                while idx < lines.len() {
                    let bl = lines[idx];
                    let btrim = bl.trim();
                    let bindent = bl.len() - bl.trim_start().len();
                    if !btrim.is_empty() {
                        if bindent <= parent_indent {
                            break;
                        }
                        if let Some(ci) = content_indent {
                            if bindent < ci {
                                break;
                            }
                        } else {
                            content_indent = Some(bindent);
                        }
                        if !btrim.starts_with('#') {
                            block_lines.push(btrim.to_owned());
                        }
                    }
                    idx += 1;
                }
            }
            for raw_stmt in &block_lines {
                if has_shell_branch_or_loop_keyword(raw_stmt) {
                    return Err(format!(
                        "workflow {label} contains shell branch/loop `{raw_stmt}` in run step"
                    ));
                }
            }
            continue;
        }
        idx += 1;
    }
    Ok(())
}

#[test]
fn workflows_have_no_shell_branches_or_loops_and_ci_subcommands_enforce_all_facts_issue_35() {
    use std::time::Duration;

    let ws = workspace_root();

    // 1. Every `.github/workflows/*.yml` `run:` or `- run:` block must only call programs sequentially
    //    (zero shell `if`, `case`, `for`, `while` or `until` branches/loops).
    let wf_dir = ws.join(".github/workflows");
    let mut checked_workflows = 0usize;
    for entry in fs::read_dir(&wf_dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("yml") {
            continue;
        }
        checked_workflows += 1;
        let text = fs::read_to_string(&path).unwrap();
        verify_workflow_yaml_no_shell_branches_or_loops(&path.display().to_string(), &text)
            .unwrap();
    }
    assert!(checked_workflows >= 3);

    // Issue #58 point 7 regression: a `- run: |` step containing a shell `for` loop must be rejected.
    let check_yml = fs::read_to_string(wf_dir.join("check.yml")).unwrap();
    let mutated_check_yml = format!(
        "{check_yml}\n      - run: |\n          for file in *.md; do echo \"$file\"; done\n"
    );
    let err_dash_run =
        verify_workflow_yaml_no_shell_branches_or_loops("check.yml", &mutated_check_yml)
            .expect_err("`- run: |` with shell `for` loop must be rejected (#58)");
    assert!(
        err_dash_run.contains("for file in *.md"),
        "got: {err_dash_run}"
    );
    let mutated_inline_dash_run =
        format!("{check_yml}\n      - run: if [ -f README.md ]; then echo hi; fi\n");
    assert!(
        verify_workflow_yaml_no_shell_branches_or_loops("check.yml", &mutated_inline_dash_run)
            .is_err()
    );

    // Issue #83 point 10: `run: find . -name notes -print` must be accepted (`find` starts with `fi` but is not `fi`).
    let find_cmd_wf = format!("{check_yml}\n      - run: find . -name notes -print\n");
    verify_workflow_yaml_no_shell_branches_or_loops("check.yml", &find_cmd_wf)
        .expect("`run: find . -name notes -print` must be accepted (#83 point 10)");

    // Issue #83 point 11: `run: | # comment` followed by a `for` loop must be rejected.
    let commented_pipe_for_wf = format!(
        "{check_yml}\n      - run: | # comment\n          for file in *.md; do echo \"$file\"; done\n"
    );
    let err_commented_pipe =
        verify_workflow_yaml_no_shell_branches_or_loops("check.yml", &commented_pipe_for_wf)
            .expect_err(
                "`run: | # comment` followed by `for` loop must be rejected (#83 point 11)",
            );
    assert!(
        err_commented_pipe.contains("for file in *.md"),
        "got: {err_commented_pipe}"
    );

    // 2. ` guidelines/engineering-guidelines.md` and `guidelines/delivery-and-ops.md` document the rules
    let eng_md = fs::read_to_string(ws.join("guidelines/engineering-guidelines.md")).unwrap();
    assert!(eng_md.contains("A workflow step may call programs one after the other"));
    let ops_md = fs::read_to_string(ws.join("guidelines/delivery-and-ops.md")).unwrap();
    assert!(ops_md.contains("dependabot_compatible_only: true"));
    assert!(ops_md.contains("GITHUB_TOKEN"));
    assert!(ops_md.contains("plugin-vMAJOR.MINOR.PATCH"));

    // 3. `openchrono ci release-tag`: valid stable + prerelease tags and every single-fact refusal
    let tmp = tempfile::tempdir().unwrap();
    let repo_root = tmp.path().join("repo");
    fs::create_dir_all(repo_root.join(".claude-plugin")).unwrap();
    fs::create_dir_all(repo_root.join("crates/openchrono")).unwrap();

    let write_versions = |p_ver: &str,
                          claude_ver_opt: Option<&str>,
                          mp_ver_opt: Option<&str>,
                          k_ver: &str| {
        fs::write(
            repo_root.join("plugin.json"),
            format!("{{\"name\":\"openchrono\",\"version\":\"{p_ver}\"}}"),
        )
        .unwrap();
        let claude_json = match claude_ver_opt {
            Some(cv) => format!("{{\"name\":\"openchrono\",\"version\":\"{cv}\"}}"),
            None => "{\"name\":\"openchrono\"}".to_owned(),
        };
        fs::write(repo_root.join(".claude-plugin/plugin.json"), claude_json).unwrap();
        let mp_json = match mp_ver_opt {
            Some(mv) => format!(
                "{{\"name\":\"openchrono\",\"plugins\":[{{\"name\":\"openchrono\",\"version\":\"{mv}\",\"source\":\"./\"}}]}}"
            ),
            None => "{\"name\":\"openchrono\",\"plugins\":[{\"name\":\"openchrono\",\"source\":\"./\"}]}".to_owned(),
        };
        fs::write(repo_root.join(".claude-plugin/marketplace.json"), mp_json).unwrap();
        fs::write(
            repo_root.join("crates/openchrono/Cargo.toml"),
            format!("[package]\nname = \"openchrono\"\nversion = \"{k_ver}\"\n"),
        )
        .unwrap();
    };
    write_versions("0.5.0", None, None, "0.5.0");

    let bin_dir = tmp.path().join("bins");
    fs::create_dir_all(&bin_dir).unwrap();
    let fake_git = bin_dir.join("fake-git");
    let fake_gh = bin_dir.join("fake-gh");
    let state_dir = tmp.path().join("state");
    fs::create_dir_all(&state_dir).unwrap();

    let head_sha = "1111111111111111111111111111111111111111";
    let parent_sha = "2222222222222222222222222222222222222222";
    let merge_sha = "3333333333333333333333333333333333333333";

    install_standin(
        &fake_git,
        json!({
            "kind": "ci_git",
            "state_dir": state_dir.to_str().unwrap()
        }),
    );
    install_standin(
        &fake_gh,
        json!({
            "kind": "ci_gh",
            "state_dir": state_dir.to_str().unwrap(),
            "log_calls": true
        }),
    );

    let reset_tag_state = || {
        let _ = fs::remove_file(state_dir.join("fail_fetch"));
        let _ = fs::remove_file(state_dir.join("not_ancestor"));
        fs::write(state_dir.join("tag_type"), "tag\n").unwrap();
        fs::write(state_dir.join("head_sha"), format!("{head_sha}\n")).unwrap();
        fs::write(state_dir.join("tag_commit"), format!("{head_sha}\n")).unwrap();
        fs::write(
            state_dir.join("tag_check_runs.json"),
            r#"{"check_runs":[{"name":"check","status":"completed","conclusion":"success"}]}"#,
        )
        .unwrap();
        write_versions("0.5.0", None, None, "0.5.0");
    };
    reset_tag_state();

    let gh_out = tmp.path().join("github_output");
    let pre = execute_release_tag(
        &repo_root,
        "v0.5.0",
        "ChronoAIProject/OpenChrono",
        Some(&gh_out),
        fake_git.to_str().unwrap(),
        fake_gh.to_str().unwrap(),
    )
    .expect("valid stable release tag");
    assert!(!pre);
    assert_eq!(fs::read_to_string(&gh_out).unwrap(), "prerelease=false\n");

    write_versions("0.5.1-rc.1", None, None, "0.5.1-rc.1");
    let pre_rc = execute_release_tag(
        &repo_root,
        "v0.5.1-rc.1",
        "ChronoAIProject/OpenChrono",
        None,
        fake_git.to_str().unwrap(),
        fake_gh.to_str().unwrap(),
    )
    .expect("valid prerelease tag");
    assert!(pre_rc);

    // Every single-fact negative mutation on `execute_release_tag` must refuse
    for (label, mutate_fn) in [
        ("bad_tag", (&|| {}) as &dyn Fn()),
        ("plugin_tag_rejected", &|| {}),
        ("plugin_json_mismatch", &|| {
            write_versions("0.5.9", None, None, "0.5.0")
        }),
        ("claude_plugin_has_version", &|| {
            write_versions("0.5.0", Some("0.5.0"), None, "0.5.0")
        }),
        ("claude_marketplace_has_version", &|| {
            write_versions("0.5.0", None, Some("0.5.0"), "0.5.0")
        }),
        ("cargo_toml_mismatch", &|| {
            write_versions("0.5.0", None, None, "0.5.9")
        }),
        ("lightweight_tag", &|| {
            fs::write(state_dir.join("tag_type"), "commit\n").unwrap();
        }),
        ("invalid_head_oid", &|| {
            fs::write(state_dir.join("head_sha"), "not-an-oid\n").unwrap();
        }),
        ("tag_commit_mismatch", &|| {
            fs::write(state_dir.join("tag_commit"), format!("{parent_sha}\n")).unwrap();
        }),
        ("not_main_ancestor", &|| {
            fs::write(state_dir.join("not_ancestor"), "1").unwrap();
        }),
        ("failed_check_run", &|| {
            fs::write(
                state_dir.join("tag_check_runs.json"),
                r#"{"check_runs":[{"name":"check","status":"completed","conclusion":"failure"}]}"#,
            )
            .unwrap();
        }),
        ("in_progress_check_run", &|| {
            fs::write(
                state_dir.join("tag_check_runs.json"),
                r#"{"check_runs":[{"name":"check","status":"in_progress","conclusion":null}]}"#,
            )
            .unwrap();
        }),
        ("wrong_check_name", &|| {
            fs::write(
                state_dir.join("tag_check_runs.json"),
                r#"{"check_runs":[{"name":"build","status":"completed","conclusion":"success"}]}"#,
            )
            .unwrap();
        }),
    ] {
        reset_tag_state();
        mutate_fn();
        let tag_arg = if label == "bad_tag" {
            "0.5.0"
        } else if label == "plugin_tag_rejected" {
            "plugin-v0.5.0"
        } else {
            "v0.5.0"
        };
        assert!(
            execute_release_tag(
                &repo_root,
                tag_arg,
                "ChronoAIProject/OpenChrono",
                None,
                fake_git.to_str().unwrap(),
                fake_gh.to_str().unwrap(),
            )
            .is_err(),
            "release-tag mutation {label} should have been refused"
        );
    }

    // 4. `openchrono ci publish-release`: checksums, prerelease flag and all negative mutations
    let dist = tmp.path().join("dist");
    fs::create_dir_all(&dist).unwrap();
    let reset_dist = || {
        for (name, bytes) in [
            ("openchrono-linux-x86_64", b"linux-bin".as_slice()),
            ("openchrono-macos-aarch64", b"macos-bin".as_slice()),
        ] {
            fs::write(dist.join(name), bytes).unwrap();
            fs::write(
                dist.join(format!("{name}.sha256")),
                format!("{}  {name}\n", sha256_hex(bytes)),
            )
            .unwrap();
        }
        let _ = fs::remove_file(state_dir.join("release_create.args"));
    };
    reset_dist();
    execute_publish_release(
        "v0.5.0",
        "ChronoAIProject/OpenChrono",
        "false",
        &dist,
        fake_gh.to_str().unwrap(),
    )
    .expect("valid stable publish");
    assert!(
        !fs::read_to_string(state_dir.join("release_create.args"))
            .unwrap()
            .contains("--prerelease")
    );

    reset_dist();
    execute_publish_release(
        "v0.5.1-alpha.1",
        "ChronoAIProject/OpenChrono",
        "true",
        &dist,
        fake_gh.to_str().unwrap(),
    )
    .expect("valid prerelease publish");
    assert!(
        fs::read_to_string(state_dir.join("release_create.args"))
            .unwrap()
            .contains("--prerelease")
    );

    for (label, tag, pre_arg, mutate_dist) in [
        ("bad_tag", "0.5.0", "false", (&|| {}) as &dyn Fn()),
        ("bad_prerelease_word", "v0.5.0", "yes", &|| {}),
        ("prerelease_mismatch_stable", "v0.5.0", "true", &|| {}),
        ("prerelease_mismatch_rc", "v0.5.1-rc.1", "false", &|| {}),
        ("missing_linux_bin", "v0.5.0", "false", &|| {
            fs::remove_file(dist.join("openchrono-linux-x86_64")).unwrap();
        }),
        ("bad_linux_sha", "v0.5.0", "false", &|| {
            fs::write(
                dist.join("openchrono-linux-x86_64.sha256"),
                format!("{}  openchrono-linux-x86_64\n", "0".repeat(64)),
            )
            .unwrap();
        }),
        ("missing_macos_bin", "v0.5.0", "false", &|| {
            fs::remove_file(dist.join("openchrono-macos-aarch64")).unwrap();
        }),
        ("bad_macos_sha", "v0.5.0", "false", &|| {
            fs::write(
                dist.join("openchrono-macos-aarch64.sha256"),
                format!("{}  wrong-name\n", sha256_hex(b"macos-bin")),
            )
            .unwrap();
        }),
    ] {
        reset_dist();
        mutate_dist();
        assert!(
            execute_publish_release(
                tag,
                "ChronoAIProject/OpenChrono",
                pre_arg,
                &dist,
                fake_gh.to_str().unwrap(),
            )
            .is_err(),
            "publish-release mutation {label} should have been refused"
        );
    }

    // 5. `openchrono ci auto-merge` & `openchrono ci landed-check` (PR #30 reproduction + negative facts)
    let reset_landed = || {
        let _ = fs::remove_file(state_dir.join("workflow_run.args"));
        let _ = fs::remove_file(state_dir.join("graphql.args"));
        let _ = fs::remove_file(state_dir.join("tip_read_once"));
        let _ = fs::remove_file(state_dir.join("recheck_tip.json"));
        fs::write(
            state_dir.join("commit_pulls.json"),
            format!(r#"[{{"number":30,"base":{{"ref":"main"}},"head":{{"sha":"{head_sha}"}}}}]"#),
        )
        .unwrap();
        fs::write(
            state_dir.join("pr.json"),
            format!(
                r#"{{"merged":true,"merge_commit_sha":"{merge_sha}","state":"closed","auto_merge":null,"base":{{"ref":"main"}}}}"#
            ),
        )
        .unwrap();
        fs::write(
            state_dir.join("tip.json"),
            format!(r#"{{"object":{{"sha":"{merge_sha}"}}}}"#),
        )
        .unwrap();
        fs::write(
            state_dir.join("wf_runs.json"),
            r#"{"total_count":0,"workflow_runs":[]}"#,
        )
        .unwrap();
        fs::write(state_dir.join("commit_checks.json"), r#"{"total_count":0}"#).unwrap();
        fs::write(
            state_dir.join("commit.json"),
            format!(r#"{{"parents":[{{"sha":"{parent_sha}"}},{{"sha":"{head_sha}"}}]}}"#),
        )
        .unwrap();
    };

    reset_landed();
    let dispatched = execute_landed_check(
        "ChronoAIProject/OpenChrono",
        head_sha,
        fake_gh.to_str().unwrap(),
        Duration::ZERO,
        Duration::ZERO,
    )
    .expect("landed-check on unchecked GITHUB_TOKEN merge");
    assert!(dispatched);
    let wf_args = fs::read_to_string(state_dir.join("workflow_run.args")).unwrap();
    assert!(
        wf_args.contains(&format!("base={parent_sha}"))
            && wf_args.contains(&format!("candidate={merge_sha}"))
            && wf_args.contains("initial=false")
    );

    // Existing workflow run or check run -> no-op (no duplicate dispatch)
    reset_landed();
    fs::write(state_dir.join("wf_runs.json"), r#"{"total_count":1}"#).unwrap();
    assert!(
        !execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .unwrap()
    );
    assert!(!state_dir.join("workflow_run.args").exists());

    reset_landed();
    fs::write(state_dir.join("commit_checks.json"), r#"{"total_count":1}"#).unwrap();
    assert!(
        !execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .unwrap()
    );
    assert!(!state_dir.join("workflow_run.args").exists());

    // Tip moved during check lookup -> no-op
    reset_landed();
    fs::write(
        state_dir.join("recheck_tip.json"),
        format!(r#"{{"object":{{"sha":"{parent_sha}"}}}}"#),
    )
    .unwrap();
    assert!(
        !execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .unwrap()
    );
    assert!(!state_dir.join("workflow_run.args").exists());

    // Missing first parent -> refused
    reset_landed();
    fs::write(state_dir.join("commit.json"), r#"{"parents":[]}"#).unwrap();
    assert!(
        execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .is_err()
    );

    // `auto-merge`: enables GraphQL auto-merge and dispatches when already merged
    reset_landed();
    let auto_dispatched = execute_auto_merge(
        "ChronoAIProject/OpenChrono",
        "PR_kwDOExample",
        "30",
        head_sha,
        fake_gh.to_str().unwrap(),
        Duration::ZERO,
        Duration::ZERO,
    )
    .expect("auto-merge immediate merge");
    assert!(auto_dispatched);
    assert!(state_dir.join("graphql.args").is_file());
    assert!(state_dir.join("workflow_run.args").is_file());

    // `auto-merge`: invalid inputs refused before GraphQL call (`repo_nonempty`, `pr_id_nonempty`,
    // `pr_number_digits`, `head_sha_valid`).
    for (bad_repo, bad_id, bad_num, bad_sha) in [
        ("", "PR_1", "30", head_sha),
        ("ChronoAIProject/OpenChrono", "", "30", head_sha),
        ("ChronoAIProject/OpenChrono", "PR_1", "30a", head_sha),
        ("ChronoAIProject/OpenChrono", "PR_1", "30", "not-sha"),
    ] {
        reset_landed();
        let err_in = execute_auto_merge(
            bad_repo,
            bad_id,
            bad_num,
            bad_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .expect_err("invalid auto-merge input must be refused");
        assert!(
            err_in.contains("Invalid arguments for openchrono ci auto-merge"),
            "got: {err_in}"
        );
        assert!(
            !state_dir.join("graphql.args").exists(),
            "GraphQL mutation must not be invoked when admit_auto_merge_inputs refuses"
        );
    }
}

fn check_workflow_write_job_safety(yaml_text: &str, file_label: &str) -> Result<usize, String> {
    #[derive(Default)]
    struct StepSpec {
        uses: Option<String>,
        with_ref: Option<String>,
        persist_credentials: Option<String>,
        has_token_env: bool,
        runs_cargo: bool,
    }

    let lines: Vec<&str> = yaml_text.lines().collect();
    let mut triggers_pull_request = false;
    let mut workflow_has_write_perm = false;
    let mut workflow_has_token_env = false;

    // Scan top-level `on:`, `permissions:` and `env:` blocks (indent 0).
    let mut i = 0usize;
    while i < lines.len() {
        let raw = lines[i];
        let trimmed = raw.trim();
        let indent = raw.len() - raw.trim_start().len();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            i += 1;
            continue;
        }
        if indent == 0 && (trimmed == "on:" || trimmed.starts_with("on:")) {
            if trimmed.contains("pull_request") {
                triggers_pull_request = true;
            }
            i += 1;
            while i < lines.len() {
                let l = lines[i];
                let t = l.trim();
                let ind = l.len() - l.trim_start().len();
                if !t.is_empty() && !t.starts_with('#') && ind == 0 {
                    break;
                }
                if !t.starts_with('#')
                    && (t.starts_with("pull_request:")
                        || t == "pull_request"
                        || t.starts_with("pull_request_target:")
                        || t == "pull_request_target")
                {
                    triggers_pull_request = true;
                }
                i += 1;
            }
            continue;
        }
        if indent == 0 && trimmed.starts_with("permissions:") {
            if trimmed.contains("write") {
                workflow_has_write_perm = true;
            }
            i += 1;
            while i < lines.len() {
                let l = lines[i];
                let t = l.trim();
                let ind = l.len() - l.trim_start().len();
                if !t.is_empty() && !t.starts_with('#') && ind == 0 {
                    break;
                }
                if !t.starts_with('#') && t.contains("write") {
                    workflow_has_write_perm = true;
                }
                i += 1;
            }
            continue;
        }
        if indent == 0 && trimmed == "env:" {
            i += 1;
            while i < lines.len() {
                let l = lines[i];
                let t = l.trim();
                let ind = l.len() - l.trim_start().len();
                if !t.is_empty() && !t.starts_with('#') && ind == 0 {
                    break;
                }
                if !t.starts_with('#')
                    && (t.starts_with("GH_TOKEN:")
                        || t.starts_with("GITHUB_TOKEN:")
                        || t.contains("github.token")
                        || t.contains("secrets."))
                {
                    workflow_has_token_env = true;
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }

    // Locate `jobs:` block (indent 0) and inspect every job (indent 2).
    let Some(jobs_start) = lines.iter().position(|l| l.trim() == "jobs:") else {
        return Ok(0);
    };
    let mut write_jobs_checked = 0usize;
    let mut j = jobs_start + 1;
    while j < lines.len() {
        let raw = lines[j];
        let trimmed = raw.trim();
        let indent = raw.len() - raw.trim_start().len();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            j += 1;
            continue;
        }
        if indent == 0 {
            break;
        }
        if indent != 2 || !trimmed.ends_with(':') {
            j += 1;
            continue;
        }
        let job_name = trimmed.trim_end_matches(':');
        let job_body_start = j + 1;
        let mut job_body_end = job_body_start;
        while job_body_end < lines.len() {
            let l = lines[job_body_end];
            let t = l.trim();
            let ind = l.len() - l.trim_start().len();
            if !t.is_empty() && !t.starts_with('#') && ind <= 2 {
                break;
            }
            job_body_end += 1;
        }

        let mut job_overrides_permissions = false;
        let mut job_has_write_perm = false;
        let mut job_has_token_env = workflow_has_token_env;
        let mut job_if_expr = String::new();
        let mut steps: Vec<StepSpec> = Vec::new();

        let mut k = job_body_start;
        while k < job_body_end {
            let l = lines[k];
            let t = l.trim();
            let ind = l.len() - l.trim_start().len();
            if t.is_empty() || t.starts_with('#') {
                k += 1;
                continue;
            }
            if ind == 4 && t.starts_with("if:") {
                job_if_expr.push_str(t.strip_prefix("if:").unwrap_or("").trim());
                job_if_expr.push(' ');
                k += 1;
                while k < job_body_end {
                    let nl = lines[k];
                    let nt = nl.trim();
                    let nind = nl.len() - nl.trim_start().len();
                    if !nt.is_empty() && !nt.starts_with('#') && nind <= 4 {
                        break;
                    }
                    if !nt.starts_with('#') {
                        job_if_expr.push_str(nt);
                        job_if_expr.push(' ');
                    }
                    k += 1;
                }
                continue;
            }
            if ind == 4 && t.starts_with("permissions:") {
                job_overrides_permissions = true;
                if t.contains("write") {
                    job_has_write_perm = true;
                }
                k += 1;
                while k < job_body_end {
                    let nl = lines[k];
                    let nt = nl.trim();
                    let nind = nl.len() - nl.trim_start().len();
                    if !nt.is_empty() && !nt.starts_with('#') && nind <= 4 {
                        break;
                    }
                    if !nt.starts_with('#') && nt.contains("write") {
                        job_has_write_perm = true;
                    }
                    k += 1;
                }
                continue;
            }
            if ind == 4 && t == "env:" {
                k += 1;
                while k < job_body_end {
                    let nl = lines[k];
                    let nt = nl.trim();
                    let nind = nl.len() - nl.trim_start().len();
                    if !nt.is_empty() && !nt.starts_with('#') && nind <= 4 {
                        break;
                    }
                    if !nt.starts_with('#')
                        && (nt.starts_with("GH_TOKEN:")
                            || nt.starts_with("GITHUB_TOKEN:")
                            || nt.contains("github.token")
                            || nt.contains("secrets."))
                    {
                        job_has_token_env = true;
                    }
                    k += 1;
                }
                continue;
            }
            if ind == 4 && t == "steps:" {
                k += 1;
                while k < job_body_end {
                    let sl = lines[k];
                    let st = sl.trim();
                    let sind = sl.len() - sl.trim_start().len();
                    if st.is_empty() || st.starts_with('#') {
                        k += 1;
                        continue;
                    }
                    if sind <= 4 {
                        break;
                    }
                    if sind == 6 && st.starts_with("- ") {
                        let mut step = StepSpec {
                            has_token_env: job_has_token_env,
                            ..StepSpec::default()
                        };
                        let mut on_first_dash_line = true;
                        while k < job_body_end {
                            let fl = lines[k];
                            let ft_raw = fl.trim();
                            let find_raw = fl.len() - fl.trim_start().len();
                            if !on_first_dash_line
                                && !ft_raw.is_empty()
                                && !ft_raw.starts_with('#')
                                && (find_raw < 6 || (find_raw == 6 && ft_raw.starts_with("- ")))
                            {
                                break;
                            }
                            let (find, ft) = if on_first_dash_line {
                                on_first_dash_line = false;
                                (8usize, ft_raw.strip_prefix("- ").unwrap_or("").trim())
                            } else {
                                (find_raw, ft_raw)
                            };
                            if ft.starts_with('#') || ft.is_empty() {
                                k += 1;
                                continue;
                            }
                            if find == 8 {
                                if let Some(u) = ft.strip_prefix("uses:") {
                                    step.uses = Some(u.trim().to_owned());
                                } else if ft == "with:" {
                                    k += 1;
                                    while k < job_body_end {
                                        let wl = lines[k];
                                        let wt = wl.trim();
                                        let wind = wl.len() - wl.trim_start().len();
                                        if !wt.is_empty() && !wt.starts_with('#') && wind <= 8 {
                                            break;
                                        }
                                        if let Some(r) = wt.strip_prefix("ref:") {
                                            step.with_ref = Some(r.trim().to_owned());
                                        } else if let Some(pc) =
                                            wt.strip_prefix("persist-credentials:")
                                        {
                                            step.persist_credentials = Some(pc.trim().to_owned());
                                        }
                                        k += 1;
                                    }
                                    continue;
                                } else if ft == "env:" {
                                    k += 1;
                                    while k < job_body_end {
                                        let el = lines[k];
                                        let et = el.trim();
                                        let eind = el.len() - el.trim_start().len();
                                        if !et.is_empty() && !et.starts_with('#') && eind <= 8 {
                                            break;
                                        }
                                        if !et.starts_with('#')
                                            && (et.starts_with("GH_TOKEN:")
                                                || et.starts_with("GITHUB_TOKEN:")
                                                || et.contains("github.token")
                                                || et.contains("secrets."))
                                        {
                                            step.has_token_env = true;
                                        }
                                        k += 1;
                                    }
                                    continue;
                                } else if let Some(after_run) = ft.strip_prefix("run:") {
                                    let r_inline = after_run.trim();
                                    if r_inline.contains("cargo ")
                                        || r_inline.starts_with("cargo\t")
                                        || r_inline == "cargo"
                                    {
                                        step.runs_cargo = true;
                                    }
                                    k += 1;
                                    while k < job_body_end {
                                        let rl = lines[k];
                                        let rt = rl.trim();
                                        let rind = rl.len() - rl.trim_start().len();
                                        if !rt.is_empty() && rind <= 8 {
                                            break;
                                        }
                                        if !rt.starts_with('#')
                                            && (rt.starts_with("cargo ")
                                                || rt.contains(" cargo ")
                                                || rt == "cargo")
                                        {
                                            step.runs_cargo = true;
                                        }
                                        k += 1;
                                    }
                                    continue;
                                }
                            }
                            k += 1;
                        }
                        steps.push(step);
                        continue;
                    }
                    k += 1;
                }
                continue;
            }
            k += 1;
        }

        let effective_write = if job_overrides_permissions {
            job_has_write_perm
        } else {
            workflow_has_write_perm
        };
        if !effective_write {
            j = job_body_end;
            continue;
        }
        write_jobs_checked += 1;

        // Rule A (#37): In EVERY job with a write permission, compilation (`cargo ...`) must run in
        // a step WITHOUT `GH_TOKEN` / `GITHUB_TOKEN` / `github.token` / `secrets.*`.
        for (s_idx, step) in steps.iter().enumerate() {
            if step.runs_cargo && step.has_token_env {
                return Err(format!(
                    "{file_label}: write-permission job `{job_name}` step #{} invokes `cargo` with a token in `env`",
                    s_idx + 1
                ));
            }
        }

        // Rule B (#37): If the workflow triggers on `pull_request` / `pull_request_target` and this
        // write-permission job is not restricted strictly to a non-PR event (`workflow_run` or `push`),
        // every `actions/checkout` step MUST pin `ref: ${{ github.event.pull_request.base.sha }}`
        // with `persist-credentials: false`.
        let restricted_to_non_pr_event = job_if_expr
            .contains("github.event_name == 'workflow_run'")
            || job_if_expr.contains("github.event_name == 'push'");
        let can_run_on_pr = triggers_pull_request && !restricted_to_non_pr_event;
        if can_run_on_pr {
            for (s_idx, step) in steps.iter().enumerate() {
                let is_checkout = step
                    .uses
                    .as_deref()
                    .is_some_and(|u| u.starts_with("actions/checkout@") || u == "actions/checkout");
                if is_checkout {
                    let Some(r) = step.with_ref.as_deref() else {
                        return Err(format!(
                            "{file_label}: pull_request write job `{job_name}` step #{} uses default checkout ref",
                            s_idx + 1
                        ));
                    };
                    if r != "${{ github.event.pull_request.base.sha }}" {
                        return Err(format!(
                            "{file_label}: pull_request write job `{job_name}` step #{} checks out `{r}` instead of `${{{{ github.event.pull_request.base.sha }}}}`",
                            s_idx + 1
                        ));
                    }
                    if step.persist_credentials.as_deref() != Some("false") {
                        return Err(format!(
                            "{file_label}: pull_request write job `{job_name}` step #{} must set `persist-credentials: false`",
                            s_idx + 1
                        ));
                    }
                }
            }
        }

        j = job_body_end;
    }
    Ok(write_jobs_checked)
}

#[test]
fn write_permission_workflow_jobs_build_base_commit_without_tokens_issue_37() {
    let ws = workspace_root();
    let wf_dir = ws.join(".github/workflows");
    let mut total_write_jobs = 0usize;
    for entry in fs::read_dir(&wf_dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("yml") {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        let count = check_workflow_write_job_safety(&text, &path.display().to_string())
            .expect("repository workflow must satisfy #37 write-job isolation");
        total_write_jobs += count;
    }
    assert_eq!(
        total_write_jobs, 3,
        "expected auto-merge, check-landed-merge and publish write jobs to be verified"
    );

    // `guidelines/delivery-and-ops.md` documents base-SHA checkout and tokenless build steps
    let ops_md = fs::read_to_string(ws.join("guidelines/delivery-and-ops.md")).unwrap();
    assert!(ops_md.contains("github.event.pull_request.base.sha"));
    assert!(ops_md.contains("without"));
    assert!(ops_md.contains("GH_TOKEN"));

    // Counterexamples: every dangerous checkout ref and token-bearing cargo build MUST fail!
    for (bad_label, bad_yaml, expected_err) in [
        (
            "checkout_workflow_sha",
            "on:\n  pull_request:\njobs:\n  auto-merge:\n    permissions:\n      pull-requests: write\n    steps:\n      - uses: actions/checkout@v4\n        with:\n          ref: ${{ github.workflow_sha }}\n          persist-credentials: false\n",
            "checks out `${{ github.workflow_sha }}`",
        ),
        (
            "checkout_github_sha",
            "on:\n  pull_request:\njobs:\n  auto-merge:\n    permissions:\n      contents: write\n    steps:\n      - uses: actions/checkout@v4\n        with:\n          ref: ${{ github.sha }}\n          persist-credentials: false\n",
            "checks out `${{ github.sha }}`",
        ),
        (
            "checkout_pr_head_sha",
            "on:\n  pull_request:\njobs:\n  auto-merge:\n    permissions:\n      actions: write\n    steps:\n      - uses: actions/checkout@v4\n        with:\n          ref: ${{ github.event.pull_request.head.sha }}\n          persist-credentials: false\n",
            "checks out `${{ github.event.pull_request.head.sha }}`",
        ),
        (
            "checkout_default_ref_omitted",
            "on:\n  pull_request:\njobs:\n  auto-merge:\n    permissions:\n      pull-requests: write\n    steps:\n      - uses: actions/checkout@v4\n        with:\n          persist-credentials: false\n",
            "uses default checkout ref",
        ),
        (
            "checkout_without_with_block",
            "on:\n  pull_request:\njobs:\n  auto-merge:\n    permissions:\n      pull-requests: write\n    steps:\n      - uses: actions/checkout@v4\n",
            "uses default checkout ref",
        ),
        (
            "inherited_top_level_write_perm",
            "on:\n  pull_request:\npermissions:\n  contents: write\njobs:\n  auto-merge:\n    steps:\n      - uses: actions/checkout@v4\n",
            "uses default checkout ref",
        ),
        (
            "cargo_run_with_gh_token_in_write_job",
            "on:\n  push:\njobs:\n  publish:\n    if: github.event_name == 'push'\n    permissions:\n      contents: write\n    steps:\n      - name: Build and publish\n        env:\n          GH_TOKEN: ${{ github.token }}\n        run: |\n          cargo run --locked -- ci publish-release\n",
            "invokes `cargo` with a token in `env`",
        ),
        (
            "cargo_build_inheriting_job_level_token",
            "on:\n  workflow_run:\njobs:\n  landed:\n    if: github.event_name == 'workflow_run'\n    permissions:\n      actions: write\n    env:\n      GH_TOKEN: ${{ github.token }}\n    steps:\n      - name: Build\n        run: cargo build --locked\n",
            "invokes `cargo` with a token in `env`",
        ),
        (
            "dash_run_first_key_with_step_gh_token",
            "on:\n  push:\njobs:\n  publish:\n    if: github.event_name == 'push'\n    permissions:\n      contents: write\n    steps:\n      - run: cargo build\n        env:\n          GH_TOKEN: ${{ github.token }}\n",
            "invokes `cargo` with a token in `env`",
        ),
        (
            "dash_env_first_key_with_step_gh_token",
            "on:\n  push:\njobs:\n  publish:\n    if: github.event_name == 'push'\n    permissions:\n      contents: write\n    steps:\n      - env:\n          GH_TOKEN: ${{ github.token }}\n        run: cargo build\n",
            "invokes `cargo` with a token in `env`",
        ),
    ] {
        let err = check_workflow_write_job_safety(bad_yaml, bad_label)
            .expect_err(&format!("counterexample {bad_label} must fail"));
        assert!(
            err.contains(expected_err),
            "counterexample {bad_label} expected '{expected_err}', got: {err}"
        );
    }
}

/// Per-fact end-to-end tests for `openchrono rehearse`, `openchrono kit` and `openchrono verus` (`#34`).
///
/// Documented logical implications where one extracted fact cannot flip an invalid input alone:
/// - `ComposeModelFacts::is_top_object`: when `config.as_object()` is `None`, `project_name_matches`,
///   `single_default_network` and `exact_three_services` are also `false`.
/// - `admit_local_docker_context::context_nonempty`: when `docker context show` outputs an empty
///   string, `execute_rehearsal_with_tools` skips `docker context inspect`, leaving
///   `inspect_ok == false`, `single_context_entry == false` and `host_is_unix_socket == false`.
/// - `PluginManifestFacts`: `.claude-plugin/plugin.json`, `.claude-plugin/marketplace.json` and
///   `plugins/marketplace.json` omit `version` so Claude Code tracks Git commit SHAs (#50), making
///   `root_has_nonempty_version` independent of `claude_omits_version`.
#[test]
fn every_extracted_fact_in_rehearse_kit_and_verus_is_enforced_issue_34() {
    // 1. `DockerBuilderFacts::endpoint_nodes`: 0 endpoints and 2 matching endpoints must both fail.
    assert!(!is_integrated_docker_builder(
        "Name: default\nDriver: docker\nNodes:\n",
        "desktop-linux"
    ));
    assert!(!is_integrated_docker_builder(
        "Name: default\nDriver: docker\nNodes:\nEndpoint: desktop-linux\nEndpoint: desktop-linux\n",
        "desktop-linux"
    ));

    // 2. `admit_local_docker_context`, `admit_rehearsal_readiness` and all 19 `RehearsalExchangeFacts`
    //    (#34 table: local Docker context, stale generation rejected, final image and digest right).
    let bin = ensure_openchrono_built_for_subcommands();
    let tmp = tempfile::tempdir().unwrap();
    let cd_dir = tmp.path().join("chrono-cd");
    fs::create_dir_all(cd_dir.join("dev")).unwrap();
    fs::write(cd_dir.join("docker-compose.yml"), "services: {}\n").unwrap();
    fs::write(cd_dir.join("dev/idp-seed.json"), "{}\n").unwrap();
    let cd_canon = cd_dir.canonicalize().unwrap();
    let state_dir = tmp.path().join("rehearse_state");
    fs::create_dir_all(&state_dir).unwrap();
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let fake_docker = bin_dir.join("docker");
    let fake_curl = bin_dir.join("curl");
    let image = format!("ghcr.io/chronoai/preview@sha256:{}", "a".repeat(64));
    let digest = format!("sha256:{}", "a".repeat(64));

    install_standin(
        &fake_docker,
        json!({
            "kind": "rehearse_docker",
            "cd_root": cd_canon.to_str().unwrap(),
            "state_dir": state_dir.to_str().unwrap()
        }),
    );
    install_standin(
        &fake_curl,
        json!({
            "kind": "rehearse_curl",
            "state_dir": state_dir.to_str().unwrap(),
            "image": image,
            "digest": digest
        }),
    );

    let clean_rehearsal_evidence = |tmp_dir: &Path| {
        if let Ok(entries) = fs::read_dir(tmp_dir) {
            for ent in entries.flatten() {
                if ent
                    .file_name()
                    .to_string_lossy()
                    .starts_with("chrono-rehearse.")
                {
                    let _ = fs::remove_dir_all(ent.path());
                }
            }
        }
    };
    let stage_tmp = tempfile::tempdir().unwrap();
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let test_path = format!("{}:{orig_path}", bin_dir.display());

    // Baseline rehearsal run passes.
    let ok_run = Command::new(&bin)
        .args(["rehearse", "--run", cd_canon.to_str().unwrap(), &image])
        .env("PATH", &test_path)
        .env("TMPDIR", stage_tmp.path())
        .env_remove("DOCKER_HOST")
        .env_remove("BUILDX_BUILDER")
        .output()
        .unwrap();
    assert!(
        ok_run.status.success(),
        "baseline rehearsal failed: {}",
        String::from_utf8_lossy(&ok_run.stderr)
    );
    // Issue #83 point 8: `rehearse_curl` checks the `If-Match` generation header, so sending the current
    // generation (`If-Match: 2`) on the second write succeeds (`200`) instead of returning a fake `409`.
    let non_stale_out = tmp.path().join("non_stale_reply.json");
    let non_stale_patch = Command::new(&fake_curl)
        .args([
            "--output",
            non_stale_out.to_str().unwrap(),
            "--request",
            "PATCH",
            "--header",
            "If-Match: 2",
            "http://127.0.0.1:48080/api/v1/projects/rehearsal/apps/preview",
        ])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&non_stale_patch.stdout),
        "200",
        "sending current generation If-Match: 2 must return 200 rather than a canned 409 (#83 point 8)"
    );
    clean_rehearsal_evidence(stage_tmp.path());

    // `DOCKER_HOST` and `BUILDX_BUILDER` environment overrides must fail (`admit_local_docker_context`).
    for (env_k, env_v) in [
        ("DOCKER_HOST", "tcp://127.0.0.1:2375"),
        ("BUILDX_BUILDER", "cloud"),
    ] {
        let bad_env = Command::new(&bin)
            .args(["rehearse", "--plan", cd_canon.to_str().unwrap()])
            .env("PATH", &test_path)
            .env("TMPDIR", stage_tmp.path())
            .env_remove("DOCKER_HOST")
            .env_remove("BUILDX_BUILDER")
            .env(env_k, env_v)
            .output()
            .unwrap();
        assert_eq!(
            bad_env.status.code(),
            Some(2),
            "env override {env_k} must fail"
        );
        assert!(
            String::from_utf8_lossy(&bad_env.stderr).contains("without endpoint or builder"),
            "unexpected stderr for {env_k}: {}",
            String::from_utf8_lossy(&bad_env.stderr)
        );
        clean_rehearsal_evidence(stage_tmp.path());
    }

    // Remaining 5 `admit_local_docker_context` conditions (`ctx_show_fail`, `ctx_empty`,
    // `inspect_fail`, `two_contexts`, `tcp_host`).
    for dmode in [
        "ctx_show_fail",
        "ctx_empty",
        "inspect_fail",
        "two_contexts",
        "tcp_host",
    ] {
        fs::write(state_dir.join("docker_mode"), dmode).unwrap();
        let bad_ctx = Command::new(&bin)
            .args(["rehearse", "--plan", cd_canon.to_str().unwrap()])
            .env("PATH", &test_path)
            .env("TMPDIR", stage_tmp.path())
            .env_remove("DOCKER_HOST")
            .env_remove("BUILDX_BUILDER")
            .output()
            .unwrap();
        assert_eq!(
            bad_ctx.status.code(),
            Some(2),
            "docker_mode {dmode} must fail"
        );
        assert!(
            String::from_utf8_lossy(&bad_ctx.stderr).contains("local Unix-socket Docker context"),
            "docker_mode {dmode} unexpected stderr: {}",
            String::from_utf8_lossy(&bad_ctx.stderr)
        );
        clean_rehearsal_evidence(stage_tmp.path());
    }
    let _ = fs::remove_file(state_dir.join("docker_mode"));

    // Issue #54 point 1 CLI verification: unknown Compose key and MongoDB registry slash are refused
    // before Docker starts any container (`docker compose up` never runs).
    for (dmode, expected_err_part) in [
        ("unknown_compose_key", "services.chrono-cd.external_links"),
        (
            "mongo_registry_slash",
            "Expected the isolated development recipe with fake backends",
        ),
        (
            "mongo_healthcheck_external_host",
            "services.mongo.healthcheck.test",
        ),
    ] {
        let _ = fs::remove_file(state_dir.join("docker_up_ran"));
        fs::write(state_dir.join("docker_mode"), dmode).unwrap();
        let bad_plan = Command::new(&bin)
            .args(["rehearse", "--plan", cd_canon.to_str().unwrap()])
            .env("PATH", &test_path)
            .env("TMPDIR", stage_tmp.path())
            .env_remove("DOCKER_HOST")
            .env_remove("BUILDX_BUILDER")
            .output()
            .unwrap();
        assert_eq!(
            bad_plan.status.code(),
            Some(2),
            "{dmode} --plan must exit 2"
        );
        assert!(
            String::from_utf8_lossy(&bad_plan.stderr).contains(expected_err_part),
            "{dmode} --plan expected '{expected_err_part}', got: {}",
            String::from_utf8_lossy(&bad_plan.stderr)
        );
        clean_rehearsal_evidence(stage_tmp.path());

        let bad_compose = Command::new(&bin)
            .args(["rehearse", "--run", cd_canon.to_str().unwrap(), &image])
            .env("PATH", &test_path)
            .env("TMPDIR", stage_tmp.path())
            .env_remove("DOCKER_HOST")
            .env_remove("BUILDX_BUILDER")
            .output()
            .unwrap();
        assert_eq!(bad_compose.status.code(), Some(2), "{dmode} must exit 2");
        assert!(
            !state_dir.join("docker_up_ran").exists(),
            "docker compose up must NOT start when {dmode} is rejected"
        );
        let stderr_txt = String::from_utf8_lossy(&bad_compose.stderr);
        assert!(
            stderr_txt.contains(expected_err_part),
            "{dmode} expected '{expected_err_part}', got: {stderr_txt}"
        );
        clean_rehearsal_evidence(stage_tmp.path());
    }
    let _ = fs::remove_file(state_dir.join("docker_mode"));

    // All 3 `admit_rehearsal_readiness` conditions + all `RehearsalExchangeFacts` conditions
    // (including #69 point 4 `org:unrelated` owner and #69 point 5 no `PUT`/`PATCH` when pre-write checks fail!).
    for (cmode, expected_substr) in [
        ("jwks_fail", "did not report readiness"),
        ("ready_exit_fail", "did not report readiness"),
        ("ready_status_bad", "did not report readiness"),
        ("account_cannot_deploy", "failed contract verification"),
        ("account_is_admin", "failed contract verification"),
        ("account_subject_missing", "failed contract verification"),
        ("account_subject_blank", "failed contract verification"),
        ("missing_wrong_error", "failed contract verification"),
        ("created_gen_bad", "failed contract verification"),
        ("created_owner_missing", "failed contract verification"),
        ("created_owner_bad", "failed contract verification"),
        ("owner_missing_in_both", "failed contract verification"),
        ("owner_blank_in_both", "failed contract verification"),
        ("owner_wrong_org_in_both", "failed contract verification"),
        ("created_project_bad", "failed contract verification"),
        ("created_name_bad", "failed contract verification"),
        ("updated_gen_bad", "failed contract verification"),
        ("stale_wrong_error", "failed contract verification"),
        ("final_gen_bad", "failed contract verification"),
        ("final_owner_bad", "failed contract verification"),
        ("final_project_bad", "failed contract verification"),
        ("final_name_bad", "failed contract verification"),
        ("final_image_bad", "failed contract verification"),
        ("final_digest_bad", "failed contract verification"),
        ("final_health_bad", "failed contract verification"),
        ("final_routes_bad", "failed contract verification"),
        ("final_port_bad", "failed contract verification"),
        ("status_empty_phase", "failed contract verification"),
        ("status_pods_not_array", "failed contract verification"),
    ] {
        let _ = fs::remove_file(state_dir.join("get_seen"));
        let _ = fs::remove_file(state_dir.join("put_seen"));
        let _ = fs::remove_file(state_dir.join("patch_seen"));
        fs::write(state_dir.join("curl_mode"), cmode).unwrap();
        let bad_run = Command::new(&bin)
            .args(["rehearse", "--run", cd_canon.to_str().unwrap(), &image])
            .env("PATH", &test_path)
            .env("TMPDIR", stage_tmp.path())
            .env_remove("DOCKER_HOST")
            .env_remove("BUILDX_BUILDER")
            .output()
            .unwrap();
        assert_eq!(
            bad_run.status.code(),
            Some(2),
            "rehearse curl_mode {cmode} must exit 2"
        );
        if matches!(
            cmode,
            "account_cannot_deploy"
                | "account_is_admin"
                | "account_subject_missing"
                | "account_subject_blank"
                | "missing_wrong_error"
        ) {
            assert!(
                !state_dir.join("put_seen").exists() && !state_dir.join("patch_seen").exists(),
                "pre-write failure `{cmode}` must stop BEFORE sending PUT or PATCH (#69 point 5)"
            );
        }
        let err = String::from_utf8_lossy(&bad_run.stderr);
        assert!(
            err.contains(expected_substr),
            "curl_mode {cmode} expected '{expected_substr}', got: {err}"
        );
        clean_rehearsal_evidence(stage_tmp.path());
    }

    // 3. `PluginManifestFacts` (#34 table: "kit: both plugin manifests have the same version")
    //    and `PluginSkillFacts` (using valid in-bundle links so `check_links` never masks `check_skills`).
    fn edit_manifest(root: &Path, rel: &str, f: &dyn Fn(&mut Value)) {
        let p = root.join(rel);
        let mut v: Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
        f(&mut v);
        fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
    }
    type KitMutator = (&'static str, Box<dyn Fn(&Path)>, &'static str);
    let kit_mutations: Vec<KitMutator> = vec![
        (
            "root_schema_missing",
            Box::new(|r| {
                edit_manifest(r, "plugin.json", &|v| v["$schema"] = json!("wrong"));
            }),
            "Agent Plugins 1.0.0 $schema",
        ),
        (
            "root_version_empty",
            Box::new(|r| {
                edit_manifest(r, "plugin.json", &|v| v["version"] = json!(""));
            }),
            "plugin.json must declare name",
        ),
        (
            "root_name_wrong",
            Box::new(|r| {
                edit_manifest(r, "plugin.json", &|v| v["name"] = json!("other"));
            }),
            "plugin.json must declare name",
        ),
        (
            "claude_name_wrong",
            Box::new(|r| {
                edit_manifest(r, ".claude-plugin/plugin.json", &|v| {
                    v["name"] = json!("other")
                });
            }),
            ".claude-plugin/plugin.json must declare name",
        ),
        (
            "claude_plugin_has_version",
            Box::new(|r| {
                edit_manifest(r, ".claude-plugin/plugin.json", &|v| {
                    v["version"] = json!("0.5.1")
                });
            }),
            ".claude-plugin/plugin.json must declare name 'openchrono' and omit version",
        ),
        (
            "claude_mp_has_version",
            Box::new(|r| {
                edit_manifest(r, ".claude-plugin/marketplace.json", &|v| {
                    v["plugins"][0]["version"] = json!("0.5.1");
                });
            }),
            ".claude-plugin/marketplace.json must omit version",
        ),
        (
            "codex_mp_has_version",
            Box::new(|r| {
                edit_manifest(r, "plugins/marketplace.json", &|v| {
                    v["plugins"][0]["version"] = json!("0.5.1");
                });
            }),
            "plugins/marketplace.json must omit version",
        ),
        (
            "claude_mp_two_plugins",
            Box::new(|r| {
                edit_manifest(r, ".claude-plugin/marketplace.json", &|v| {
                    let first = v["plugins"][0].clone();
                    v["plugins"].as_array_mut().unwrap().push(first);
                });
            }),
            ".claude-plugin/marketplace.json must declare one",
        ),
        (
            "claude_mp_name_wrong",
            Box::new(|r| {
                edit_manifest(r, ".claude-plugin/marketplace.json", &|v| {
                    v["plugins"][0]["name"] = json!("other");
                });
            }),
            ".claude-plugin/marketplace.json must target root",
        ),
        (
            "claude_mp_source_wrong",
            Box::new(|r| {
                edit_manifest(r, ".claude-plugin/marketplace.json", &|v| {
                    v["plugins"][0]["source"] = json!("./sub");
                });
            }),
            ".claude-plugin/marketplace.json must target root",
        ),
        (
            "codex_mp_two_plugins",
            Box::new(|r| {
                edit_manifest(r, "plugins/marketplace.json", &|v| {
                    let first = v["plugins"][0].clone();
                    v["plugins"].as_array_mut().unwrap().push(first);
                });
            }),
            "plugins/marketplace.json must declare one",
        ),
        (
            "codex_mp_name_wrong",
            Box::new(|r| {
                edit_manifest(r, "plugins/marketplace.json", &|v| {
                    v["plugins"][0]["name"] = json!("other");
                });
            }),
            "plugins/marketplace.json must target local root",
        ),
        (
            "codex_mp_source_wrong",
            Box::new(|r| {
                edit_manifest(r, "plugins/marketplace.json", &|v| {
                    v["plugins"][0]["source"] = json!({"source": "local", "path": "./sub"});
                });
            }),
            "plugins/marketplace.json must target local root",
        ),
        // `PluginSkillFacts` mutations with valid relative links so `check_links` passes.
        (
            "zh_missing_link_to_en",
            Box::new(|r| {
                let p = r.join("README.zh.md");
                let txt = fs::read_to_string(&p)
                    .unwrap()
                    .replace("[English](README.md)", "[Overview](skills/verify/SKILL.md)");
                fs::write(&p, txt).unwrap();
            }),
            "README.zh.md must link to README.md",
        ),
        (
            "en_missing_chrono_harness_link",
            Box::new(|r| {
                let p = r.join("README.md");
                let txt = fs::read_to_string(&p).unwrap().replace(
                    "https://github.com/chrono-harness/chrono-harness-main",
                    "https://example.org/other",
                );
                fs::write(&p, txt).unwrap();
            }),
            "README.md must link to Chrono Harness",
        ),
        (
            "zh_missing_chrono_harness_link",
            Box::new(|r| {
                let p = r.join("README.zh.md");
                let txt = fs::read_to_string(&p).unwrap().replace(
                    "https://github.com/chrono-harness/chrono-harness-main",
                    "https://example.org/other",
                );
                fs::write(&p, txt).unwrap();
            }),
            "README.zh.md must link to Chrono Harness",
        ),
        (
            "readme_missing_guideline_link",
            Box::new(|r| {
                let p = r.join("README.zh.md");
                let needle = format!("]({})", GUIDELINES[0]);
                let txt = fs::read_to_string(&p)
                    .unwrap()
                    .replace(&needle, "](README.md)");
                fs::write(&p, txt).unwrap();
            }),
            "missing shared guideline link",
        ),
        (
            "readme_missing_skill_link",
            Box::new(|r| {
                let p = r.join("README.zh.md");
                let txt = fs::read_to_string(&p)
                    .unwrap()
                    .replace("](skills/architect/SKILL.md)", "](README.md)");
                fs::write(&p, txt).unwrap();
            }),
            "missing workflow link",
        ),
        (
            "skill_missing_shared_guideline_ref_with_valid_link",
            Box::new(|r| {
                let p = r.join("skills/implement/SKILL.md");
                let mut txt = fs::read_to_string(&p).unwrap();
                for g in GUIDELINES {
                    let g_base = g.strip_prefix("guidelines/").unwrap_or(g);
                    txt = txt.replace(&format!("../../guidelines/{g_base}"), "../verify/SKILL.md");
                }
                txt = txt.replace("../../guidelines/", "../verify/");
                fs::write(&p, txt).unwrap();
            }),
            "expected reference to shared ../../guidelines/",
        ),
    ];

    for (label, mutate_kit, expected_msg) in &kit_mutations {
        let (_tmp_k, k_root) = clone_plugin_to_temp();
        mutate_kit(&k_root);
        let err = validate_plugin(&k_root, None)
            .expect_err(&format!("kit mutation {label} must be refused"));
        assert!(
            err.contains(expected_msg),
            "kit mutation {label} expected '{expected_msg}', got: {err}"
        );
    }

    // 4. `is_verus_run_verified`: change one field of Verus JSON output at a time (with `pin = None`
    //    for `has_version` and `has_commit` so `pin_matches` stays `true`).
    let base_verus = json!({
        "verus": {
            "version": "0.2026.12.06.d8ac11a",
            "commit": "d8ac11accc6e2977d3f2b528d81cca437b47f18f",
        },
        "verification-results": {
            "success": true,
            "errors": 0,
            "verified": 42,
            "is-verifying-entire-crate": true,
            "encountered-error": false,
            "encountered-vir-error": false,
        }
    });
    for (label, mutate_v) in [
        (
            "empty_version",
            Box::new(|v: &mut Value| v["verus"]["version"] = json!("")) as Box<dyn Fn(&mut Value)>,
        ),
        (
            "empty_commit",
            Box::new(|v| v["verus"]["commit"] = json!("")),
        ),
        (
            "reported_success_false",
            Box::new(|v| v["verification-results"]["success"] = json!(false)),
        ),
        (
            "errors_nonzero",
            Box::new(|v| v["verification-results"]["errors"] = json!(1)),
        ),
        (
            "not_verifying_entire_crate",
            Box::new(|v| v["verification-results"]["is-verifying-entire-crate"] = json!(false)),
        ),
        (
            "encountered_compiler_error",
            Box::new(|v| v["verification-results"]["encountered-error"] = json!(true)),
        ),
        (
            "encountered_vir_error",
            Box::new(|v| v["verification-results"]["encountered-vir-error"] = json!(true)),
        ),
    ] {
        let mut candidate = base_verus.clone();
        mutate_v(&mut candidate);
        assert!(
            parse_and_verify_verus_json(
                0,
                &serde_json::to_vec(&candidate).unwrap(),
                "verify.openchrono",
                "crates/openchrono/src/lib.rs",
                None,
            )
            .is_none(),
            "is_verus_run_verified case {label} was not refused"
        );
    }
}

/// Per-fact end-to-end tests for `openchrono ci` (`ci_cmd.rs`, `#34` comment 10-row table).
///
/// Documented logical implications where one extracted fact in `ci_cmd.rs` or `kit.rs` cannot flip
/// an invalid input alone:
/// - `ReleaseTagFacts::{tag_format_valid, head_oid_valid}`: when `tag_format_valid` is `false`,
///   `plugin_manifest_matches_tag`, `claude_manifest_matches_tag`, `crate_version_matches_tag` and
///   `git_object_is_annotated_tag` all stay `false`; when `head_oid_valid` is `false`,
///   `tagged_commit_matches_head`, `head_is_main_ancestor` and `has_completed_passing_check_run`
///   all stay `false`.
/// - `ReleasePublishFacts::{prerelease_arg_valid, linux_binary_present, macos_binary_present}`:
///   `prerelease_arg_matches_tag` checks `prerelease_arg_valid && ...`, and `inspect_asset` returns
///   `(false, false)` when a binary file is missing so `*_sha256_matches` is simultaneously `false`.
/// - `LandedCheckFacts::head_sha_valid`: callers `execute_auto_merge` and `execute_landed_check`
///   validate `is_git_commit_oid(head_sha)` up front, and inside `dispatch_check_for_merged_commit`
///   `!head_sha_valid` skips commit lookup so `target_matches_rechecked_tip` and
///   `first_parent_sha_valid` remain `false`.
/// - `decide_landed_poll_step::stop_when_check_running`: `execute_landed_check` is the only callsite
///   passing `stop_when_check_running = false`, and it simultaneously passes
///   `check_still_running_for_head = false`, so `(stop_when_check_running && check_still_running_for_head)`
///   evaluates to `false` either way.
/// - `LicenseInventoryFacts::table_header_present`: rows are only parsed after both the header and
///   separator lines are seen, so when `resolved_packages_nonempty` is `true` a missing header leaves
///   `listed` empty and `missing_packages == expected.len() > 0`.
#[test]
fn every_extracted_fact_in_ci_cmd_is_enforced_end_to_end_issue_34() {
    use std::time::Duration;

    let tmp = tempfile::tempdir().unwrap();
    let state_dir = tmp.path().join("state");
    fs::create_dir_all(&state_dir).unwrap();
    let dist_dir = tmp.path().join("dist");
    fs::create_dir_all(&dist_dir).unwrap();
    let fake_gh = tmp.path().join("fake-gh");

    let head_sha = "1111111111111111111111111111111111111111";
    let parent_sha = "2222222222222222222222222222222222222222";
    let merge_sha = "3333333333333333333333333333333333333333";
    let newer_sha = "4444444444444444444444444444444444444444";
    let other_head = "5555555555555555555555555555555555555555";

    for (name, bytes) in [
        ("openchrono-linux-x86_64", b"linux-bin".as_slice()),
        ("openchrono-macos-aarch64", b"macos-bin".as_slice()),
    ] {
        fs::write(dist_dir.join(name), bytes).unwrap();
        fs::write(
            dist_dir.join(format!("{name}.sha256")),
            format!("{}  {name}\n", sha256_hex(bytes)),
        )
        .unwrap();
    }

    install_standin(
        &fake_gh,
        json!({
            "kind": "ci_gh",
            "state_dir": state_dir.to_str().unwrap(),
            "head_sha": head_sha,
            "newer_sha": newer_sha,
            "log_calls": true
        }),
    );

    let reset_state = || {
        for f in [
            "fail_release_create",
            "fail_workflow_run",
            "fail_graphql",
            "release_create.args",
            "workflow_run.args",
            "graphql.args",
            "pr_polled_once",
            "pr_first.json",
        ] {
            let _ = fs::remove_file(state_dir.join(f));
        }
        fs::write(
            state_dir.join("commit_pulls.json"),
            format!(r#"[{{"number":30,"base":{{"ref":"main"}},"head":{{"sha":"{head_sha}"}}}}]"#),
        )
        .unwrap();
        fs::write(
            state_dir.join("pr.json"),
            format!(
                r#"{{"merged":true,"merge_commit_sha":"{merge_sha}","state":"closed","auto_merge":null,"base":{{"ref":"main"}}}}"#
            ),
        )
        .unwrap();
        fs::write(
            state_dir.join("tip.json"),
            format!(r#"{{"object":{{"sha":"{merge_sha}"}}}}"#),
        )
        .unwrap();
        fs::write(
            state_dir.join("head_wf_runs.json"),
            r#"{"total_count":0,"workflow_runs":[]}"#,
        )
        .unwrap();
        fs::write(
            state_dir.join("target_wf_runs.json"),
            r#"{"total_count":0,"workflow_runs":[]}"#,
        )
        .unwrap();
        fs::write(state_dir.join("commit_checks.json"), r#"{"total_count":0}"#).unwrap();
        fs::write(
            state_dir.join("commit.json"),
            format!(r#"{{"parents":[{{"sha":"{parent_sha}"}},{{"sha":"{head_sha}"}}]}}"#),
        )
        .unwrap();
        fs::write(
            state_dir.join("newer_commit.json"),
            format!(r#"{{"parents":[{{"sha":"{merge_sha}"}}]}}"#),
        )
        .unwrap();
    };

    // Row 1 (`#94` point 1 & point 2):
    // - Pull request merged into `dev` (`base.ref == "dev"`): BOTH `landed-check` and `auto-merge`
    //   inspect `repos/{repo}/git/ref/heads/dev` (not `main`) and dispatch `check.yml --ref dev`!
    // - Pull request with an invalid/empty `base.ref` does NOT dispatch.
    // - `skills/project-setup/SKILL.md` names both `.chrono-harness/pr-policy.json` (`chrono-harness-template`,
    //   `chrono-app-template`) and `.chrono-harness/pr.json` (`chrono-harness-copier`).
    let setup_skill_md = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/project-setup/SKILL.md"),
    )
    .expect("read skills/project-setup/SKILL.md");
    assert!(
        setup_skill_md.contains(".chrono-harness/pr-policy.json")
            && setup_skill_md.contains(".chrono-harness/pr.json")
            && setup_skill_md.contains("chrono-harness-copier"),
        "project-setup SKILL.md must name both pr-policy.json and pr.json by layout (#94 point 2)"
    );

    reset_state();
    let _ = fs::remove_file(state_dir.join("gh_calls.log"));
    // Make `tip_main.json` point to `other_head` (which is NOT `merge_sha` and has no commit entry)
    // while `tip_dev.json` points to `merge_sha`, proving `dev` tip is queried rather than `main`!
    fs::write(
        state_dir.join("tip_main.json"),
        format!(r#"{{"object":{{"sha":"{other_head}"}}}}"#),
    )
    .unwrap();
    fs::write(
        state_dir.join("tip_dev.json"),
        format!(r#"{{"object":{{"sha":"{merge_sha}"}}}}"#),
    )
    .unwrap();
    fs::write(
        state_dir.join("commit_pulls.json"),
        format!(r#"[{{"number":30,"base":{{"ref":"dev"}},"head":{{"sha":"{head_sha}"}}}}]"#),
    )
    .unwrap();
    fs::write(
        state_dir.join("pr.json"),
        format!(
            r#"{{"merged":true,"merge_commit_sha":"{merge_sha}","state":"closed","auto_merge":null,"base":{{"ref":"dev"}}}}"#
        ),
    )
    .unwrap();
    assert!(
        execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .expect("landed-check on dev merge must succeed (#94 point 1)")
    );
    let dev_landed_wf = fs::read_to_string(state_dir.join("workflow_run.args")).unwrap();
    let dev_landed_log = fs::read_to_string(state_dir.join("gh_calls.log")).unwrap();
    assert!(
        dev_landed_wf.contains("--ref dev")
            && dev_landed_wf.contains(&format!("candidate={merge_sha}"))
            && dev_landed_wf.contains(&format!("base={parent_sha}")),
        "landed-check on dev PR must dispatch check.yml with --ref dev, got: {dev_landed_wf}"
    );
    assert!(
        dev_landed_log.contains("/git/ref/heads/dev")
            && !dev_landed_log.contains("/git/ref/heads/main"),
        "landed-check on dev PR must read /git/ref/heads/dev and not main, got:\n{dev_landed_log}"
    );

    let _ = fs::remove_file(state_dir.join("workflow_run.args"));
    let _ = fs::remove_file(state_dir.join("tip_read_once"));
    let _ = fs::remove_file(state_dir.join("gh_calls.log"));
    assert!(
        execute_auto_merge(
            "ChronoAIProject/OpenChrono",
            "PR_kwDODev30",
            "30",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .expect("auto-merge immediate merge into dev must succeed (#94 point 1)")
    );
    let dev_auto_wf = fs::read_to_string(state_dir.join("workflow_run.args")).unwrap();
    let dev_auto_log = fs::read_to_string(state_dir.join("gh_calls.log")).unwrap();
    assert!(
        dev_auto_wf.contains("--ref dev")
            && dev_auto_wf.contains(&format!("candidate={merge_sha}")),
        "auto-merge on dev PR must dispatch check.yml with --ref dev, got: {dev_auto_wf}"
    );
    assert!(
        dev_auto_log.contains("/git/ref/heads/dev")
            && !dev_auto_log.contains("/git/ref/heads/main"),
        "auto-merge on dev PR must read /git/ref/heads/dev and not main, got:\n{dev_auto_log}"
    );
    let _ = fs::remove_file(state_dir.join("tip_main.json"));
    let _ = fs::remove_file(state_dir.join("tip_dev.json"));

    // Empty or unsafe `base.ref` in `commit_pulls.json` -> skipped / refused without dispatching.
    reset_state();
    fs::write(
        state_dir.join("commit_pulls.json"),
        format!(r#"[{{"number":30,"base":{{"ref":"../bad"}},"head":{{"sha":"{head_sha}"}}}}]"#),
    )
    .unwrap();
    assert!(
        !execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .unwrap()
    );
    assert!(!state_dir.join("workflow_run.args").exists());

    // Row 2: `landed-check`: head of pull request is not the checked `head_sha` -> must NOT dispatch.
    reset_state();
    fs::write(
        state_dir.join("commit_pulls.json"),
        format!(r#"[{{"number":30,"base":{{"ref":"main"}},"head":{{"sha":"{other_head}"}}}}]"#),
    )
    .unwrap();
    assert!(
        !execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .unwrap()
    );
    assert!(!state_dir.join("workflow_run.args").exists());

    // Row 3: `landed-check`: `main` tip is newer than `merge_sha`, so the newer commit is checked!
    reset_state();
    fs::write(
        state_dir.join("tip.json"),
        format!(r#"{{"object":{{"sha":"{newer_sha}"}}}}"#),
    )
    .unwrap();
    assert!(
        execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .unwrap()
    );
    let newer_wf_args = fs::read_to_string(state_dir.join("workflow_run.args")).unwrap();
    assert!(
        newer_wf_args.contains(&format!("candidate={newer_sha}"))
            && newer_wf_args.contains(&format!("base={merge_sha}")),
        "expected newer main tip {newer_sha} checked against parent {merge_sha}, got: {newer_wf_args}"
    );

    // Row 4: Waiting: the pull request is NOT merged (`merged: false, state: "closed", auto_merge: null`)
    //        -> neither `landed-check` nor `auto-merge` may treat it as merged or dispatch `check.yml`.
    reset_state();
    fs::write(
        state_dir.join("pr.json"),
        r#"{"merged":false,"merge_commit_sha":null,"state":"closed","auto_merge":null}"#,
    )
    .unwrap();
    assert!(
        !execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .unwrap()
    );
    assert!(!state_dir.join("workflow_run.args").exists());
    assert!(
        !execute_auto_merge(
            "ChronoAIProject/OpenChrono",
            "PR_kwDOExample",
            "30",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .unwrap()
    );
    assert!(!state_dir.join("workflow_run.args").exists());

    // Positive waiting transition: open PR with `auto_merge` enabled on poll #1 that merges on poll #2
    // dispatches `check.yml`.
    reset_state();
    fs::write(
        state_dir.join("pr_first.json"),
        r#"{"merged":false,"merge_commit_sha":null,"state":"open","auto_merge":{"enabled_by":{}}}"#,
    )
    .unwrap();
    assert!(
        execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .unwrap()
    );
    assert!(state_dir.join("workflow_run.args").is_file());

    // Row 5: Waiting: the pull request is closed on poll #1 (`state_open == false`, even with `auto_merge` object)
    //        while poll #2 would report `merged: true`: must stop on poll #1 without dispatching!
    for use_auto_merge_cmd in [false, true] {
        reset_state();
        fs::write(
            state_dir.join("pr_first.json"),
            r#"{"merged":false,"merge_commit_sha":null,"state":"closed","auto_merge":{"enabled_by":{}}}"#,
        )
        .unwrap();
        let res = if use_auto_merge_cmd {
            execute_auto_merge(
                "ChronoAIProject/OpenChrono",
                "PR_kwDOExample",
                "30",
                head_sha,
                fake_gh.to_str().unwrap(),
                Duration::ZERO,
                Duration::ZERO,
            )
            .unwrap()
        } else {
            execute_landed_check(
                "ChronoAIProject/OpenChrono",
                head_sha,
                fake_gh.to_str().unwrap(),
                Duration::ZERO,
                Duration::ZERO,
            )
            .unwrap()
        };
        assert!(
            !res && !state_dir.join("workflow_run.args").exists(),
            "closed PR on poll #1 must stop without polling into merge (auto_merge_cmd={use_auto_merge_cmd})"
        );
    }

    // Row 6: Waiting: `auto_merge` is disabled on poll #1 (`state: "open", auto_merge: null`)
    //        while poll #2 would report `merged: true`: must stop on poll #1 without dispatching!
    for use_auto_merge_cmd in [false, true] {
        reset_state();
        fs::write(
            state_dir.join("pr_first.json"),
            r#"{"merged":false,"merge_commit_sha":null,"state":"open","auto_merge":null}"#,
        )
        .unwrap();
        let res = if use_auto_merge_cmd {
            execute_auto_merge(
                "ChronoAIProject/OpenChrono",
                "PR_kwDOExample",
                "30",
                head_sha,
                fake_gh.to_str().unwrap(),
                Duration::ZERO,
                Duration::ZERO,
            )
            .unwrap()
        } else {
            execute_landed_check(
                "ChronoAIProject/OpenChrono",
                head_sha,
                fake_gh.to_str().unwrap(),
                Duration::ZERO,
                Duration::ZERO,
            )
            .unwrap()
        };
        assert!(
            !res && !state_dir.join("workflow_run.args").exists(),
            "open PR with auto_merge=null on poll #1 must stop immediately (auto_merge_cmd={use_auto_merge_cmd})"
        );
    }

    // Row 7: `auto-merge`: a check for `head_sha` is still running (`status: "in_progress"`) on poll #1
    //        while poll #2 would report `merged: true`: `auto-merge` must stop on poll #1 (`Ok(false)`).
    reset_state();
    fs::write(
        state_dir.join("pr_first.json"),
        r#"{"merged":false,"merge_commit_sha":null,"state":"open","auto_merge":{"enabled_by":{}}}"#,
    )
    .unwrap();
    fs::write(
        state_dir.join("head_wf_runs.json"),
        r#"{"total_count":1,"workflow_runs":[{"status":"in_progress"}]}"#,
    )
    .unwrap();
    assert!(
        !execute_auto_merge(
            "ChronoAIProject/OpenChrono",
            "PR_kwDOExample",
            "30",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .unwrap()
    );
    assert!(!state_dir.join("workflow_run.args").exists());

    // Row 8: `auto-merge`: GraphQL `enablePullRequestAutoMerge` call fails -> must return `Err`.
    reset_state();
    fs::write(state_dir.join("fail_graphql"), "1").unwrap();
    let err_gql = execute_auto_merge(
        "ChronoAIProject/OpenChrono",
        "PR_kwDOExample",
        "30",
        head_sha,
        fake_gh.to_str().unwrap(),
        Duration::ZERO,
        Duration::ZERO,
    )
    .expect_err("failing GraphQL mutation must return Err");
    assert!(
        err_gql.contains("enablePullRequestAutoMerge failed"),
        "got: {err_gql}"
    );

    // Row 9: `publish-release`: `gh release create` fails -> must return `Err`.
    reset_state();
    fs::write(state_dir.join("fail_release_create"), "1").unwrap();
    let err_rel = execute_publish_release(
        "v0.5.0",
        "ChronoAIProject/OpenChrono",
        "false",
        &dist_dir,
        fake_gh.to_str().unwrap(),
    )
    .expect_err("failing gh release create must return Err");
    assert!(
        err_rel.contains("gh release create failed"),
        "got: {err_rel}"
    );

    // Row 10: Starting `check.yml` (`gh workflow run check.yml`) fails -> must return `Err`.
    reset_state();
    fs::write(state_dir.join("fail_workflow_run"), "1").unwrap();
    let err_wf1 = execute_landed_check(
        "ChronoAIProject/OpenChrono",
        head_sha,
        fake_gh.to_str().unwrap(),
        Duration::ZERO,
        Duration::ZERO,
    )
    .expect_err("failing gh workflow run in landed-check must return Err");
    assert!(
        err_wf1.contains("gh workflow run check.yml failed"),
        "got: {err_wf1}"
    );
    let err_wf2 = execute_auto_merge(
        "ChronoAIProject/OpenChrono",
        "PR_kwDOExample",
        "30",
        head_sha,
        fake_gh.to_str().unwrap(),
        Duration::ZERO,
        Duration::ZERO,
    )
    .expect_err("failing gh workflow run in auto-merge must return Err");
    assert!(
        err_wf2.contains("gh workflow run check.yml failed"),
        "got: {err_wf2}"
    );
}

#[test]
fn plugin_release_pins_and_annotated_plugin_tag_enforce_all_14_facts_issue_50() {
    let ws = workspace_root();
    let sample_rel =
        "skills/verify/examples/chrono-harness-backend/.config/mise/conf.d/openchrono.toml";
    let sample_readme_rel = "skills/verify/examples/chrono-harness-backend/README.md";
    let host_mise_src = fs::read_to_string(ws.join(".config/mise/conf.d/openchrono.toml")).unwrap();
    let sample_mise_src = fs::read_to_string(ws.join(sample_rel)).unwrap();

    let extract_val = |line_prefix: &str, key: &str| -> String {
        let line = sample_mise_src
            .lines()
            .find(|l| l.trim_start().starts_with(line_prefix))
            .expect("expected line in sample openchrono.toml");
        let after = line.split(&format!("{key} = \"")).nth(1).unwrap();
        after.split('"').next().unwrap().to_owned()
    };
    let cur_ver = extract_val("version", "version");
    let lin_sha = extract_val("linux-x64", "checksum");
    let mac_sha = extract_val("macos-arm64", "checksum");
    let alt_lin_sha = format!("sha256:00000000{}", &lin_sha["sha256:".len() + 8..]);
    let alt_mac_sha = format!("sha256:00000000{}", &mac_sha["sha256:".len() + 8..]);
    let host_alt_lin_sha = format!("sha256:ffffffff{}", &lin_sha["sha256:".len() + 8..]);
    let plugin_tag_name = format!("plugin-v{cur_ver}");
    let bin_tag_name = format!("v{cur_ver}");
    let branch_needle = format!("--branch {plugin_tag_name} ");
    let http_needle = format!("`http:openchrono` `{bin_tag_name}`");

    // 1. Static & host-mise single-fact mutations (facts 1..=10 of `PluginReleasePinFacts`).
    type PinMutator = (&'static str, Box<dyn Fn(&Path)>, String);
    let lin_sha_c1 = lin_sha.clone();
    let mac_sha_c1 = mac_sha.clone();
    let branch_c1 = branch_needle.clone();
    let branch_c2 = branch_needle.clone();
    let lin_sha_c2 = lin_sha.clone();
    let alt_lin_c2 = alt_lin_sha.clone();
    let mac_sha_c2 = mac_sha.clone();
    let alt_mac_c2 = alt_mac_sha.clone();
    let http_c1 = http_needle.clone();
    let http_c2 = http_needle.clone();
    let lin_sha_c3 = lin_sha.clone();
    let host_alt_c3 = host_alt_lin_sha.clone();
    let bin_tag_c1 = bin_tag_name.clone();
    let bin_tag_c2 = bin_tag_name.clone();

    let pin_mutations: Vec<PinMutator> = vec![
        (
            "sample_pin_identical_platform_shas",
            Box::new(move |r| {
                // Make linux and macos share the exact same sha256 across all files so ONLY
                // `sample_pin_valid` (`linux_sha256 != macos_sha256`) fails.
                for rel in [sample_rel, "README.md", "README.zh.md"] {
                    let p = r.join(rel);
                    let t = fs::read_to_string(&p)
                        .unwrap()
                        .replace(&mac_sha_c1, &lin_sha_c1);
                    fs::write(&p, t).unwrap();
                }
            }),
            "invalid version, release URLs or distinct SHA-256 checksums".to_owned(),
        ),
        (
            "readme_en_missing_plugin_tag",
            Box::new(move |r| {
                let p = r.join("README.md");
                let t = fs::read_to_string(&p)
                    .unwrap()
                    .replace(&branch_c1, "--branch main ");
                fs::write(&p, t).unwrap();
            }),
            format!("README.md must clone `--branch {plugin_tag_name}`"),
        ),
        (
            "readme_zh_missing_plugin_tag",
            Box::new(move |r| {
                let p = r.join("README.zh.md");
                let t = fs::read_to_string(&p)
                    .unwrap()
                    .replace(&branch_c2, "--branch main ");
                fs::write(&p, t).unwrap();
            }),
            format!("README.zh.md must clone `--branch {plugin_tag_name}`"),
        ),
        (
            "readme_en_binary_branch_clone",
            Box::new(move |r| {
                let p = r.join("README.md");
                let mut t = fs::read_to_string(&p).unwrap();
                t.push_str(&format!(
                    "\n<!-- bad legacy example: git clone --branch {bin_tag_c1} -->\n"
                ));
                fs::write(&p, t).unwrap();
            }),
            format!("README.md must clone `--branch {plugin_tag_name}` rather than `--branch v*`"),
        ),
        (
            "readme_zh_binary_branch_clone",
            Box::new(move |r| {
                let p = r.join("README.zh.md");
                let mut t = fs::read_to_string(&p).unwrap();
                t.push_str(&format!(
                    "\n<!-- bad legacy example: git clone --branch {bin_tag_c2} -->\n"
                ));
                fs::write(&p, t).unwrap();
            }),
            format!(
                "README.zh.md must clone `--branch {plugin_tag_name}` rather than `--branch v*`"
            ),
        ),
        (
            "readme_en_checksum_mismatch",
            Box::new(move |r| {
                let p = r.join("README.md");
                let t = fs::read_to_string(&p)
                    .unwrap()
                    .replace(&lin_sha_c2, &alt_lin_c2);
                fs::write(&p, t).unwrap();
            }),
            "README.md release version/URLs/checksums do not match".to_owned(),
        ),
        (
            "readme_zh_checksum_mismatch",
            Box::new(move |r| {
                let p = r.join("README.zh.md");
                let t = fs::read_to_string(&p)
                    .unwrap()
                    .replace(&mac_sha_c2, &alt_mac_c2);
                fs::write(&p, t).unwrap();
            }),
            "README.zh.md release version/URLs/checksums do not match".to_owned(),
        ),
        (
            "guideline_version_mismatch",
            Box::new(move |r| {
                let p = r.join("guidelines/chrono-harness-ci.md");
                let t = fs::read_to_string(&p)
                    .unwrap()
                    .replace(&http_c1, "`http:openchrono` `v0.5.0`");
                fs::write(&p, t).unwrap();
            }),
            format!("guidelines/chrono-harness-ci.md must name `http:openchrono` `{bin_tag_name}`"),
        ),
        (
            "sample_readme_version_mismatch",
            Box::new(move |r| {
                let p = r.join(sample_readme_rel);
                let t = fs::read_to_string(&p)
                    .unwrap()
                    .replace(&http_c2, "`http:openchrono` `v0.5.0`");
                fs::write(&p, t).unwrap();
            }),
            format!("README.md must name `http:openchrono` `{bin_tag_name}`"),
        ),
        (
            "host_mise_comment_mismatch",
            Box::new(move |r| {
                let host_path = r.join(".config/mise/conf.d/openchrono.toml");
                fs::create_dir_all(host_path.parent().unwrap()).unwrap();
                let bad_host = host_mise_src.replace(&lin_sha_c3, &host_alt_c3);
                fs::write(host_path, bad_host).unwrap();
            }),
            "commented reference pins do not match".to_owned(),
        ),
    ];

    for (label, mutate_fn, expected_msg) in &pin_mutations {
        let (_tmp_p, p_root) = clone_plugin_to_temp();
        mutate_fn(&p_root);
        let err =
            check_checkout(&p_root).expect_err(&format!("release pin mutation {label} must fail"));
        assert!(
            err.contains(expected_msg.as_str()),
            "mutation {label} expected '{expected_msg}', got: {err}"
        );
    }

    // 2. Git tag invariants (facts 11..=14 of `PluginReleasePinFacts`):
    //    Build a synthetic Git history with commit C0 (old 0.5.0 pins + binary tag `v{cur_ver}`),
    //    commit C1 (new `{cur_ver}` pins + `plugin-v{cur_ver}` reference), and commit C2.
    let (_tmp_g, g_root) = clone_plugin_to_temp();
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(&g_root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };

    let valid_sample = fs::read_to_string(g_root.join(sample_rel)).unwrap();
    let valid_en = fs::read_to_string(g_root.join("README.md")).unwrap();
    let valid_zh = fs::read_to_string(g_root.join("README.zh.md")).unwrap();
    let stale_sample = valid_sample.replace(&cur_ver, "0.5.0");
    let stale_en = valid_en
        .replace(&plugin_tag_name, "plugin-v0.5.0")
        .replace(&cur_ver, "0.5.0");
    let stale_zh = valid_zh
        .replace(&plugin_tag_name, "plugin-v0.5.0")
        .replace(&cur_ver, "0.5.0");
    fs::write(g_root.join(sample_rel), &stale_sample).unwrap();
    fs::write(g_root.join("README.md"), &stale_en).unwrap();
    fs::write(g_root.join("README.zh.md"), &stale_zh).unwrap();
    let c0_sha = commit_temp_repo(&g_root);
    run_git(&[
        "-c",
        "user.name=Example",
        "-c",
        "user.email=example@example.invalid",
        "tag",
        "-a",
        &bin_tag_name,
        &c0_sha,
        "-m",
        "Binary release tag before checksum PR",
    ]);

    // C1: checksum PR commit updating pins to `cur_ver`.
    fs::write(g_root.join(sample_rel), &valid_sample).unwrap();
    fs::write(g_root.join("README.md"), &valid_en).unwrap();
    fs::write(g_root.join("README.zh.md"), &valid_zh).unwrap();
    run_git(&["add", "-A"]);
    run_git(&[
        "-c",
        "user.name=Example",
        "-c",
        "user.email=example@example.invalid",
        "commit",
        "--no-gpg-sign",
        "-q",
        "-m",
        "Pin released checksums",
    ]);
    check_checkout(&g_root).expect("checksum-pinning commit C1 must pass before plugin tag exists");

    // C2: a follow-up commit after C1 (`plugin_tag_required` is now `true`!).
    let mut en_c2 = valid_en.clone();
    en_c2.push('\n');
    fs::write(g_root.join("README.md"), &en_c2).unwrap();
    run_git(&["add", "README.md"]);
    run_git(&[
        "-c",
        "user.name=Example",
        "-c",
        "user.email=example@example.invalid",
        "commit",
        "--no-gpg-sign",
        "-q",
        "-m",
        "Follow-up commit C2",
    ]);

    // Fact 11/12: `plugin_tag_required == true && plugin_tag_present == false` -> refused!
    let err_missing_tag = check_checkout(&g_root)
        .expect_err("follow-up commit after checksum PR must fail if plugin tag was forgotten");
    assert!(
        err_missing_tag.contains(&format!("Missing annotated Git tag `{plugin_tag_name}`")),
        "got: {err_missing_tag}"
    );

    // Fact 13: lightweight `plugin-v{cur_ver}` on valid C1 (`plugin_tag_is_annotated == false`) -> refused!
    run_git(&["tag", &plugin_tag_name, "HEAD^1"]);
    let err_lightweight =
        check_checkout(&g_root).expect_err("lightweight plugin tag must be refused");
    assert!(
        err_lightweight.contains("must be an annotated tag object"),
        "got: {err_lightweight}"
    );
    run_git(&["tag", "-d", &plugin_tag_name]);

    // Fact 14: annotated `plugin-v{cur_ver}` pointing at C0 (`0.5.0` checksums! Exact #50 bug!) -> refused!
    run_git(&[
        "-c",
        "user.name=Example",
        "-c",
        "user.email=example@example.invalid",
        "tag",
        "-a",
        &plugin_tag_name,
        &c0_sha,
        "-m",
        "Mis-pointed plugin tag with stale 0.5.0 checksums",
    ]);
    let err_stale_tag = check_checkout(&g_root)
        .expect_err("annotated plugin tag with stale 0.5.0 checksums must be refused");
    assert!(
        err_stale_tag.contains(&format!(
            "does not contain valid manifests and matching `{bin_tag_name}` CLI checksums"
        )),
        "got: {err_stale_tag}"
    );
    run_git(&["tag", "-d", &plugin_tag_name]);

    // Positive: annotated `plugin-v{cur_ver}` pointing at C1 (matching checksums!) -> passes!
    run_git(&[
        "-c",
        "user.name=Example",
        "-c",
        "user.email=example@example.invalid",
        "tag",
        "-a",
        &plugin_tag_name,
        "HEAD^1",
        "-m",
        "OpenChrono plugin release tag",
    ]);
    check_checkout(&g_root).expect("valid annotated plugin tag with matching checksums must pass");

    // Reopened #50 regression: adding a plugin file after `plugin-v{cur_ver}` was tagged must STILL
    // pass `check_checkout` at `HEAD` because `check_release_pins` compares only the 5 pin files!
    run_git(&["tag", "-d", &plugin_tag_name]);
    let change_review_rel = "skills/interrogate/references/change-review.md";
    let saved_change_review = fs::read(g_root.join(change_review_rel)).unwrap();
    let claude_manifest_rel = ".claude-plugin/plugin.json";
    let saved_claude_manifest = fs::read(g_root.join(claude_manifest_rel)).unwrap();

    run_git(&["rm", "-q", change_review_rel]);
    fs::write(
        g_root.join(claude_manifest_rel),
        r#"{"name":"openchrono","version":"0.5.1"}"#,
    )
    .unwrap();
    run_git(&["add", claude_manifest_rel]);
    run_git(&[
        "-c",
        "user.name=Example",
        "-c",
        "user.email=example@example.invalid",
        "commit",
        "--no-gpg-sign",
        "-q",
        "-m",
        "Historical plugin tag before new plugin file was added",
    ]);
    run_git(&[
        "-c",
        "user.name=Example",
        "-c",
        "user.email=example@example.invalid",
        "tag",
        "-a",
        &plugin_tag_name,
        "HEAD",
        "-m",
        "Historical plugin tag",
    ]);

    // Now restore the full current plugin bundle (simulating a PR adding `change-review.md` to
    // `plugin_file_list()` and removing `"version"` from `.claude-plugin/plugin.json` while
    // `plugin-v0.5.1` remains on the earlier commit!).
    fs::create_dir_all(g_root.join(change_review_rel).parent().unwrap()).unwrap();
    fs::write(g_root.join(change_review_rel), &saved_change_review).unwrap();
    fs::write(g_root.join(claude_manifest_rel), &saved_claude_manifest).unwrap();
    run_git(&["add", change_review_rel, claude_manifest_rel]);
    run_git(&[
        "-c",
        "user.name=Example",
        "-c",
        "user.email=example@example.invalid",
        "commit",
        "--no-gpg-sign",
        "-q",
        "-m",
        "Add new plugin file after plugin-v0.5.1 exists",
    ]);
    check_checkout(&g_root).expect(
        "adding a plugin file while an older plugin-v0.5.1 tag exists without it must pass kit check (#50)",
    );
}

#[test]
fn documented_verus_proved_functions_sample_configs_and_zero_shell_scripts_issue_56() {
    let ws = workspace_root();

    // 1. Live workspace checkout passes `check_checkout` (including `check_documented_proven_functions`
    //    against `crates/openchrono/src/*.rs`).
    check_checkout(&ws).expect("live repository checkout must pass kit check");

    // 2. Copy plugin bundle + `crates/openchrono/src` into an isolated temporary checkout and verify
    //    that naming a nonexistent function after "Verus-proved" fails `check_checkout`.
    let tmp = tempfile::tempdir().unwrap();
    let files = validate_plugin(&ws, None).unwrap();
    for (rel, bytes) in &files {
        let p = tmp.path().join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&p, bytes).unwrap();
    }
    let dst_src = tmp.path().join("crates/openchrono/src");
    fs::create_dir_all(&dst_src).unwrap();
    for ent in fs::read_dir(ws.join("crates/openchrono/src")).unwrap() {
        let ent = ent.unwrap();
        let p = ent.path();
        if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("rs") {
            fs::copy(&p, dst_src.join(p.file_name().unwrap())).unwrap();
        }
    }
    check_checkout(tmp.path()).expect("copied bundle with real crates/openchrono/src must pass");

    let local_ci_path = tmp.path().join("skills/verify/references/local-ci.md");
    let orig_local_ci = fs::read_to_string(&local_ci_path).unwrap();
    assert!(
        orig_local_ci.contains("`admit_harness_report`")
            && !orig_local_ci.contains("adjudicate_local_check"),
        "local-ci.md must name admit_harness_report"
    );

    for (mutated_text, expected_missing) in [
        (
            orig_local_ci.replace("`admit_harness_report`", "`adjudicate_local_check`"),
            "adjudicate_local_check",
        ),
        (
            format!("{orig_local_ci}\n Checked via Verus-proved `nonexistent_direct_fn`.\n"),
            "nonexistent_direct_fn",
        ),
        (
            format!(
                "{orig_local_ci}\n Checked via Verus-proved function `verified_receipts::missing_qualified_fn()`.\n"
            ),
            "verified_receipts::missing_qualified_fn()",
        ),
        (
            format!(
                "{orig_local_ci}\n Checked via Verus-proved predicates: `admit_harness_report` and `missing_chained_fn`.\n"
            ),
            "missing_chained_fn",
        ),
    ] {
        fs::write(&local_ci_path, mutated_text).unwrap();
        let err = check_checkout(tmp.path())
            .expect_err("nonexistent Verus-proved function in Markdown must fail check_checkout");
        assert!(
            err.contains(expected_missing),
            "expected error naming `{expected_missing}`, got: {err}"
        );
    }
    fs::write(&local_ci_path, &orig_local_ci).unwrap();

    // 3. Sample backend `.chrono-harness/rules.json` and `.chrono-harness/workflow.json` (#56 points 8 & 9).
    let sample_rules: Value = serde_json::from_slice(
        &fs::read(
            ws.join("skills/verify/examples/chrono-harness-backend/.chrono-harness/rules.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        sample_rules["exclude"],
        json!(["method.development-languages", "test.external-commands"])
    );
    let sample_wf: Value = serde_json::from_slice(
        &fs::read(
            ws.join("skills/verify/examples/chrono-harness-backend/.chrono-harness/workflow.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        sample_wf["integration"]["tests"],
        json!(["policy-tests", "adapter-tests", "rust-contract-inventory"])
    );

    // 4. Zero shell scripts or sh stand-ins anywhere in `crates/openchrono-tests` (#56 point 5).
    let sh_shebang = concat!("#!/bin/", "sh");
    let bin_sh = concat!("/bin/", "sh");
    let mut stack = vec![ws.join("crates/openchrono-tests")];
    let mut scanned_rs = 0usize;
    while let Some(dir) = stack.pop() {
        for ent in fs::read_dir(&dir).unwrap() {
            let ent = ent.unwrap();
            let p = ent.path();
            if p.is_dir() {
                if p.join("CACHEDIR.TAG").is_file() {
                    continue;
                }
                stack.push(p);
            } else if p.is_file() {
                assert_ne!(
                    p.extension().and_then(|e| e.to_str()),
                    Some("sh"),
                    "unexpected shell script in openchrono-tests: {}",
                    p.display()
                );
                if p.extension().and_then(|e| e.to_str()) == Some("rs") {
                    scanned_rs += 1;
                    let src = fs::read_to_string(&p).unwrap();
                    assert!(
                        !src.contains(sh_shebang) && !src.contains(bin_sh),
                        "{} must not contain shell stand-ins (#56 point 5)",
                        p.display()
                    );
                }
            }
        }
    }
    assert!(
        scanned_rs >= 7,
        "expected all test and stand-in .rs files scanned"
    );

    // 5. Issue #69 point 3: `skills/verify/SKILL.md` and `skills/implement/SKILL.md` agree with
    //    `skills/verify/references/local-ci.md` on omitting `--base` for a root commit without parents.
    for skill_rel in ["skills/verify/SKILL.md", "skills/implement/SKILL.md"] {
        let skill_txt = fs::read_to_string(ws.join(skill_rel)).unwrap();
        assert!(
            skill_txt.contains("omitting `--base` for a root commit without parents"),
            "{skill_rel} must document omitting --base on a root commit (#69 point 3)"
        );
        assert!(
            !skill_txt.contains("openchrono check --base \"$base\""),
            "{skill_rel} must not hardcode unconditional `--base \"$base\"` (#69 point 3)"
        );
    }
}

#[test]
fn verus_example_unit_tests_execute_and_kit_checks_pins_modules_and_quoted_workflow_loops_issue_71()
{
    let ws = workspace_root();

    // --- Point 1: Compile and run all 5 `#[test]` functions in `skills/verify/examples/verus/remaining.rs`
    //     (2 tests) and `reservation.rs` (3 tests), and verify mutating `Some(3)` -> `Some(2)` fails! ---
    let ex_tmp = tempfile::tempdir().unwrap();
    for (rel, bin_name, expected_passed) in [
        (
            "skills/verify/examples/verus/remaining.rs",
            "ex_remaining",
            2usize,
        ),
        (
            "skills/verify/examples/verus/reservation.rs",
            "ex_reservation",
            3usize,
        ),
    ] {
        let src_path = ws.join(rel);
        let out_bin = ex_tmp.path().join(bin_name);
        let comp = Command::new("rustc")
            .args([
                "--edition=2021",
                "--test",
                src_path.to_str().unwrap(),
                "-o",
                out_bin.to_str().unwrap(),
            ])
            .output()
            .expect("compile Verus example with rustc --test");
        assert!(
            comp.status.success(),
            "compiling {rel} failed: {}",
            String::from_utf8_lossy(&comp.stderr)
        );
        let run_out = Command::new(&out_bin)
            .output()
            .expect("run compiled Verus example test binary");
        let stdout_txt = String::from_utf8_lossy(&run_out.stdout);
        assert!(
            run_out.status.success()
                && stdout_txt.contains(&format!(
                    "test result: ok. {expected_passed} passed; 0 failed"
                )),
            "{rel} tests failed or count mismatched:\n{stdout_txt}\n{}",
            String::from_utf8_lossy(&run_out.stderr)
        );
    }

    // Mutate `remaining(4, 1), Some(3)` -> `remaining(4, 1), Some(2)` in a temporary copy and confirm failure!
    let mutated_rem_src = ex_tmp.path().join("remaining_bad.rs");
    let mutated_rem_bin = ex_tmp.path().join("remaining_bad");
    let orig_rem_txt =
        fs::read_to_string(ws.join("skills/verify/examples/verus/remaining.rs")).unwrap();
    let bad_rem_txt = orig_rem_txt.replace("remaining(4, 1), Some(3)", "remaining(4, 1), Some(2)");
    assert_ne!(orig_rem_txt, bad_rem_txt);
    fs::write(&mutated_rem_src, bad_rem_txt).unwrap();
    assert!(
        Command::new("rustc")
            .args([
                "--edition=2021",
                "--test",
                mutated_rem_src.to_str().unwrap(),
                "-o",
                mutated_rem_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    let bad_rem_run = Command::new(&mutated_rem_bin).output().unwrap();
    assert!(
        !bad_rem_run.status.success()
            && String::from_utf8_lossy(&bad_rem_run.stdout)
                .contains("tests::exact_remainder_including_equality ... FAILED"),
        "wrong expectation in remaining.rs must fail: {}",
        String::from_utf8_lossy(&bad_rem_run.stdout)
    );

    // --- Point 2: `kit check` refuses swapped Linux/macOS `sha256:` checksums in `README.md` / `README.zh.md`
    //     AND refuses checksums moved into trailing `#` comments in `sample/openchrono.toml`! ---
    let sample_mise_rel =
        "skills/verify/examples/chrono-harness-backend/.config/mise/conf.d/openchrono.toml";
    let sample_mise_txt = fs::read_to_string(ws.join(sample_mise_rel)).unwrap();
    let mut lin_sha = String::new();
    let mut mac_sha = String::new();
    for line in sample_mise_txt.lines() {
        let t = line.trim();
        if t.starts_with("linux-x64") {
            let idx = t.find("sha256:").unwrap();
            lin_sha = t[idx..idx + 71].to_owned();
        } else if t.starts_with("macos-arm64") {
            let idx = t.find("sha256:").unwrap();
            mac_sha = t[idx..idx + 71].to_owned();
        }
    }
    assert_eq!(lin_sha.len(), 71);
    assert_eq!(mac_sha.len(), 71);
    assert_ne!(lin_sha, mac_sha);

    for readme_rel in ["README.md", "README.zh.md"] {
        let (_tmp_sw, sw_root) = clone_plugin_to_temp();
        let rpath = sw_root.join(readme_rel);
        let swapped = fs::read_to_string(&rpath)
            .unwrap()
            .replace(&lin_sha, "__SWAP_TMP_SHA__")
            .replace(&mac_sha, &lin_sha)
            .replace("__SWAP_TMP_SHA__", &mac_sha);
        fs::write(&rpath, swapped).unwrap();
        let err_sw = check_checkout(&sw_root).expect_err(&format!(
            "swapped Linux/macOS checksums in {readme_rel} must fail (#71 point 2a)"
        ));
        assert!(
            err_sw.contains("release version/URLs/checksums do not match"),
            "got: {err_sw}"
        );
    }

    {
        let (_tmp_cm, cm_root) = clone_plugin_to_temp();
        let spath = cm_root.join(sample_mise_rel);
        let commented_checksums: String = fs::read_to_string(&spath)
            .unwrap()
            .lines()
            .map(|l| {
                if let Some((before, after)) = l.split_once(", checksum = ")
                    && let Some(without_brace) = after.trim().strip_suffix('}')
                {
                    return format!("{before} }} # checksum = {}", without_brace.trim());
                }
                l.to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        fs::write(&spath, commented_checksums).unwrap();
        let err_cm = check_checkout(&cm_root).expect_err(
            "commented-out checksums in sample openchrono.toml must fail (#71 point 2b)",
        );
        assert!(
            err_cm.contains("invalid version, release URLs or distinct SHA-256 checksums"),
            "got: {err_cm}"
        );
    }

    // --- Point 3: `kit check` checks the module prefix on qualified `Verus-proved` references! ---
    {
        let (_tmp_m, m_root) = clone_plugin_to_temp();
        // Copy `crates/openchrono/src` so `check_documented_proven_functions` inspects real modules.
        let dst_src = m_root.join("crates/openchrono/src");
        fs::create_dir_all(&dst_src).unwrap();
        for ent in fs::read_dir(ws.join("crates/openchrono/src")).unwrap() {
            let ent = ent.unwrap();
            if ent.path().is_file() {
                fs::copy(ent.path(), dst_src.join(ent.file_name())).unwrap();
            }
        }
        let local_ci_rel = "skills/verify/references/local-ci.md";
        let orig_local_ci = fs::read_to_string(m_root.join(local_ci_rel)).unwrap();

        // Valid module qualification passes:
        fs::write(
            m_root.join(local_ci_rel),
            format!("{orig_local_ci}\nVerified via Verus-proved function `verified_receipts::admit_harness_report()`.\n"),
        )
        .unwrap();
        check_checkout(&m_root)
            .expect("valid owning module `verified_receipts::admit_harness_report()` must pass");

        // Nonexistent or wrong owning module fails:
        for bad_ref in [
            "no_such_module::admit_harness_report()",
            "verified_logs::admit_harness_report()",
            "extra::verified_receipts::admit_harness_report()",
        ] {
            fs::write(
                m_root.join(local_ci_rel),
                format!("{orig_local_ci}\nVerified via Verus-proved function `{bad_ref}`.\n"),
            )
            .unwrap();
            let err_mod = check_checkout(&m_root)
                .expect_err(&format!("wrong module `{bad_ref}` must fail (#71 point 3)"));
            assert!(err_mod.contains(bad_ref), "got: {err_mod}");
        }
    }

    // --- Point 4: Sample backend README describes `.chrono-harness/FILEMAP.json` accurately! ---
    let sample_readme =
        fs::read_to_string(ws.join("skills/verify/examples/chrono-harness-backend/README.md"))
            .unwrap();
    let sample_filemap: Value = serde_json::from_slice(
        &fs::read(
            ws.join("skills/verify/examples/chrono-harness-backend/.chrono-harness/FILEMAP.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let fm_files = sample_filemap["files"].as_array().unwrap();
    let zero_edge_count = fm_files
        .iter()
        .filter(|e| e["edges"].as_array().is_some_and(Vec::is_empty))
        .count();
    assert!(zero_edge_count > 0);
    assert!(
        !sample_readme.contains("maps every file to"),
        "sample README must not claim FILEMAP.json maps every file to test edges (#71 point 4)"
    );
    assert!(
        sample_readme.contains("edges: []"),
        "sample README must describe `edges: []` on documentation/host metadata (#71 point 4)"
    );

    // --- Point 5: Workflow shell branch/loop check catches single- and double-quoted one-line `run:` steps! ---
    let check_yml = fs::read_to_string(ws.join(".github/workflows/check.yml")).unwrap();
    for quoted_step in [
        "      - run: 'for x in a b; do echo \"$x\"; done'\n",
        "      - run: \"for x in a b; do echo \\\"$x\\\"; done\"\n",
        "      - run: 'if [ -f Cargo.toml ]; then echo yes; fi'\n",
    ] {
        let mutated_wf = format!("{check_yml}\n{quoted_step}");
        assert!(
            verify_workflow_yaml_no_shell_branches_or_loops("check.yml", &mutated_wf).is_err(),
            "quoted loop/branch step must be rejected (#71 point 5): {quoted_step}"
        );
    }
}

#[test]
fn issue_102_landed_check_inspects_every_matching_pr_in_both_orders() {
    use std::time::Duration;

    let tmp = tempfile::Builder::new()
        .prefix("openchrono-102-landed-")
        .tempdir()
        .expect("tempdir");
    let state_dir = tmp.path().join("gh-state");
    fs::create_dir_all(&state_dir).unwrap();

    let head_sha = "1111111111111111111111111111111111111111";
    let merge_dev_sha = "2222222222222222222222222222222222222222";
    let parent_dev_sha = "3333333333333333333333333333333333333333";
    let merge_main_sha = "4444444444444444444444444444444444444444";
    let parent_main_sha = "5555555555555555555555555555555555555555";

    let fake_gh = tmp.path().join("fake-gh-102");
    install_standin(
        &fake_gh,
        json!({
            "kind": "ci_gh",
            "state_dir": state_dir.to_str().unwrap(),
            "head_sha": head_sha,
            "newer_sha": "6666666666666666666666666666666666666666",
            "log_calls": true
        }),
    );

    let setup_two_merged_prs = |dev_first: bool, dev_checked: bool, main_checked: bool| {
        for entry in fs::read_dir(&state_dir).unwrap() {
            let _ = fs::remove_file(entry.unwrap().path());
        }
        let pr_dev = format!(
            r#"{{"number":30,"merged_at":"2026-12-29T15:00:00Z","base":{{"ref":"dev"}},"head":{{"sha":"{head_sha}"}}}}"#
        );
        let pr_main = format!(
            r#"{{"number":31,"merged_at":"2026-12-29T15:00:05Z","base":{{"ref":"main"}},"head":{{"sha":"{head_sha}"}}}}"#
        );
        let pulls_json = if dev_first {
            format!("[{pr_dev},{pr_main}]")
        } else {
            format!("[{pr_main},{pr_dev}]")
        };
        fs::write(state_dir.join("commit_pulls.json"), pulls_json).unwrap();
        fs::write(
            state_dir.join("pr_30.json"),
            format!(
                r#"{{"merged":true,"merge_commit_sha":"{merge_dev_sha}","state":"closed","auto_merge":null,"base":{{"ref":"dev"}}}}"#
            ),
        )
        .unwrap();
        fs::write(
            state_dir.join("pr_31.json"),
            format!(
                r#"{{"merged":true,"merge_commit_sha":"{merge_main_sha}","state":"closed","auto_merge":null,"base":{{"ref":"main"}}}}"#
            ),
        )
        .unwrap();
        fs::write(
            state_dir.join("tip_dev.json"),
            format!(r#"{{"object":{{"sha":"{merge_dev_sha}"}}}}"#),
        )
        .unwrap();
        fs::write(
            state_dir.join("tip_main.json"),
            format!(r#"{{"object":{{"sha":"{merge_main_sha}"}}}}"#),
        )
        .unwrap();
        fs::write(
            state_dir.join(format!("commit_{merge_dev_sha}.json")),
            format!(r#"{{"parents":[{{"sha":"{parent_dev_sha}"}}]}}"#),
        )
        .unwrap();
        fs::write(
            state_dir.join(format!("commit_{merge_main_sha}.json")),
            format!(r#"{{"parents":[{{"sha":"{parent_main_sha}"}}]}}"#),
        )
        .unwrap();
        fs::write(
            state_dir.join(format!("wf_runs_{merge_dev_sha}.json")),
            format!(r#"{{"total_count":{}}}"#, usize::from(dev_checked)),
        )
        .unwrap();
        fs::write(
            state_dir.join(format!("wf_runs_{merge_main_sha}.json")),
            format!(r#"{{"total_count":{}}}"#, usize::from(main_checked)),
        )
        .unwrap();
        fs::write(
            state_dir.join(format!("commit_checks_{merge_dev_sha}.json")),
            r#"{"total_count":0}"#,
        )
        .unwrap();
        fs::write(
            state_dir.join(format!("commit_checks_{merge_main_sha}.json")),
            r#"{"total_count":0}"#,
        )
        .unwrap();
    };

    // 1. Hotfix merged to `dev` (already has a check) and `main` (needs a check), tested in BOTH list orders!
    for dev_first in [true, false] {
        setup_two_merged_prs(dev_first, true, false);
        let dispatched = execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .expect("landed-check with two PRs for one head_sha");
        assert!(
            dispatched,
            "unchecked main merge commit must receive a check dispatch regardless of PR order (dev_first={dev_first})"
        );
        let all_dispatches =
            fs::read_to_string(state_dir.join("workflow_run_all.log")).unwrap_or_default();
        let lines: Vec<&str> = all_dispatches.lines().collect();
        assert_eq!(
            lines.len(),
            1,
            "only the unchecked main merge commit should be dispatched (dev_first={dev_first}), got: {all_dispatches}"
        );
        assert!(
            lines[0].contains("--ref main")
                && lines[0].contains(&format!("candidate={merge_main_sha}"))
                && lines[0].contains(&format!("base={parent_main_sha}")),
            "expected main check dispatch, got: {}",
            lines[0]
        );
    }

    // 2. Both `dev` AND `main` merge commits lack a check, tested in BOTH list orders -> BOTH get dispatched!
    for dev_first in [true, false] {
        setup_two_merged_prs(dev_first, false, false);
        let dispatched = execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .expect("landed-check when both merged PRs lack checks");
        assert!(dispatched);
        let all_dispatches =
            fs::read_to_string(state_dir.join("workflow_run_all.log")).unwrap_or_default();
        let lines: Vec<&str> = all_dispatches.lines().collect();
        assert_eq!(
            lines.len(),
            2,
            "each merge commit without a check must get one (dev_first={dev_first}), got: {all_dispatches}"
        );
        let (expected_first, expected_second) = if dev_first {
            (
                ("--ref dev", merge_dev_sha, parent_dev_sha),
                ("--ref main", merge_main_sha, parent_main_sha),
            )
        } else {
            (
                ("--ref main", merge_main_sha, parent_main_sha),
                ("--ref dev", merge_dev_sha, parent_dev_sha),
            )
        };
        assert!(
            lines[0].contains(expected_first.0)
                && lines[0].contains(&format!("candidate={}", expected_first.1))
                && lines[0].contains(&format!("base={}", expected_first.2)),
            "unexpected first dispatch (dev_first={dev_first}): {}",
            lines[0]
        );
        assert!(
            lines[1].contains(expected_second.0)
                && lines[1].contains(&format!("candidate={}", expected_second.1))
                && lines[1].contains(&format!("base={}", expected_second.2)),
            "unexpected second dispatch (dev_first={dev_first}): {}",
            lines[1]
        );
    }

    // 3. Both `dev` and `main` merge commits already have checks -> returns Ok(false) and dispatches nothing!
    setup_two_merged_prs(true, true, true);
    assert!(
        !execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .expect("landed-check when both merged PRs are already checked")
    );
    assert!(!state_dir.join("workflow_run_all.log").exists());

    // 4. PR #103 Review Point 2a: First or second PR's base branch (`dev`) was deleted after merge
    //    (HTTP 404 / Not Found) -> skipped without error in BOTH list orders, `main` gets its check,
    //    and `openchrono ci landed-check` exits with code 0!
    let gh_bin_dir = tmp.path().join("gh-bin");
    fs::create_dir_all(&gh_bin_dir).unwrap();
    let gh_on_path = gh_bin_dir.join("gh");
    install_standin(
        &gh_on_path,
        json!({
            "kind": "ci_gh",
            "state_dir": state_dir.to_str().unwrap(),
            "head_sha": head_sha,
            "newer_sha": "6666666666666666666666666666666666666666",
            "log_calls": true
        }),
    );

    for dev_first in [true, false] {
        setup_two_merged_prs(dev_first, false, false);
        let _ = fs::remove_file(state_dir.join("tip_dev.json"));
        fs::write(state_dir.join("not_found_tip_dev"), "1").unwrap();
        let dispatched = execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .expect("deleted base branch must be skipped without error (PR #103 review point 2)");
        assert!(
            dispatched,
            "main merge commit must still get its check when sibling base branch was deleted (dev_first={dev_first})"
        );
        let all_dispatches =
            fs::read_to_string(state_dir.join("workflow_run_all.log")).unwrap_or_default();
        let lines: Vec<&str> = all_dispatches.lines().collect();
        assert_eq!(
            lines.len(),
            1,
            "expected exactly 1 check dispatch for main (dev_first={dev_first}), got: {all_dispatches}"
        );
        assert!(
            lines[0].contains("--ref main")
                && lines[0].contains(&format!("candidate={merge_main_sha}")),
            "expected main check dispatch, got: {}",
            lines[0]
        );
    }

    let ws = workspace_root();
    let local_target = tmp.path().join("oc-target");
    assert!(
        Command::new("cargo")
            .args([
                "build",
                "--offline",
                "--locked",
                "--manifest-path",
                ws.join("crates/openchrono/Cargo.toml").to_str().unwrap(),
                "--target-dir",
                local_target.to_str().unwrap(),
            ])
            .status()
            .expect("build openchrono for cli landed-check test")
            .success()
    );
    let oc_bin = local_target.join("debug/openchrono");

    // Subprocess exit-code check (0) with deleted base branch first:
    setup_two_merged_prs(true, false, true);
    let _ = fs::remove_file(state_dir.join("tip_dev.json"));
    fs::write(state_dir.join("not_found_tip_dev"), "1").unwrap();
    let old_path = std::env::var("PATH").unwrap_or_default();
    let sub_path = format!("{}:{old_path}", gh_bin_dir.display());
    let out_deleted = Command::new(&oc_bin)
        .args([
            "ci",
            "landed-check",
            "--repo",
            "ChronoAIProject/OpenChrono",
            "--head-sha",
            head_sha,
        ])
        .env("PATH", &sub_path)
        .output()
        .expect("run openchrono ci landed-check with deleted base branch");
    assert!(
        out_deleted.status.success(),
        "landed-check must exit 0 when a merged PR's base branch was deleted, stderr: {}",
        String::from_utf8_lossy(&out_deleted.stderr)
    );

    // 5. PR #103 Review Point 2b: A REAL error on one pull request (e.g. HTTP 502 reading `dev` ref
    //    or HTTP 500 reading PR #30) does NOT stop the other pull request (`main` still gets its check
    //    in BOTH list orders!), and the command returns Err / exits with code 1!
    for dev_first in [true, false] {
        setup_two_merged_prs(dev_first, false, false);
        fs::write(state_dir.join("error_tip_dev"), "1").unwrap();
        let err = execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .expect_err("real error on dev ref must return Err after checking all PRs");
        assert!(
            err.contains("Failed reading dev ref") && err.contains("502"),
            "expected collected error from dev ref, got: {err}"
        );
        let all_dispatches =
            fs::read_to_string(state_dir.join("workflow_run_all.log")).unwrap_or_default();
        let lines: Vec<&str> = all_dispatches.lines().collect();
        assert_eq!(
            lines.len(),
            1,
            "main must STILL get its check even when dev PR failed (dev_first={dev_first}), got: {all_dispatches}"
        );
        assert!(
            lines[0].contains("--ref main")
                && lines[0].contains(&format!("candidate={merge_main_sha}")),
            "expected main check dispatch despite dev error, got: {}",
            lines[0]
        );
    }

    for dev_first in [true, false] {
        setup_two_merged_prs(dev_first, false, false);
        fs::write(state_dir.join("error_pr_30"), "1").unwrap();
        let err = execute_landed_check(
            "ChronoAIProject/OpenChrono",
            head_sha,
            fake_gh.to_str().unwrap(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .expect_err("real error reading PR #30 must return Err after checking PR #31");
        assert!(
            err.contains("Failed reading PR #30") && err.contains("500"),
            "expected collected error from PR #30, got: {err}"
        );
        let all_dispatches =
            fs::read_to_string(state_dir.join("workflow_run_all.log")).unwrap_or_default();
        let lines: Vec<&str> = all_dispatches.lines().collect();
        assert_eq!(
            lines.len(),
            1,
            "main PR #31 must STILL get its check when reading PR #30 fails (dev_first={dev_first}), got: {all_dispatches}"
        );
    }

    // Subprocess exit-code check (1) when PR #30 errors first and PR #31 (`main`) still needs a check:
    setup_two_merged_prs(true, false, false);
    fs::write(state_dir.join("error_pr_30"), "1").unwrap();
    let out_real_err = Command::new(&oc_bin)
        .args([
            "ci",
            "landed-check",
            "--repo",
            "ChronoAIProject/OpenChrono",
            "--head-sha",
            head_sha,
        ])
        .env("PATH", &sub_path)
        .output()
        .expect("run openchrono ci landed-check with real PR error");
    assert_eq!(
        out_real_err.status.code(),
        Some(1),
        "landed-check must exit 1 after collecting a real PR error"
    );
    let sub_dispatches =
        fs::read_to_string(state_dir.join("workflow_run_all.log")).unwrap_or_default();
    assert!(
        sub_dispatches.contains("--ref main")
            && sub_dispatches.contains(&format!("candidate={merge_main_sha}")),
        "subprocess landed-check must still dispatch main before exiting 1, got: {sub_dispatches}"
    );
}

#[test]
fn issue_120_kit_multiline_proven_fn_lists_and_linked_heading_anchors() {
    let ws = workspace_root();

    // --- Point 8: A single line break between documented Verus-proved function names MUST continue
    //     extracting the list, while an empty line (paragraph boundary) MUST stop extraction! ---
    for multiline_sample in [
        "Verus-proved predicates: `admit_harness_report` and\n`admit_harness_reprot`.",
        "Verus-proved predicates:\n`admit_harness_report`,\n`admit_harness_reprot`.",
        "Verus-proved predicates: `admit_harness_report` or\n`admit_harness_reprot`.",
        "Verus-proved predicates: `admit_harness_report` /\n`admit_harness_reprot`.",
    ] {
        let extracted: Vec<String> = extract_documented_proven_functions(multiline_sample)
            .into_iter()
            .map(|(_, short)| short)
            .collect();
        assert_eq!(
            extracted,
            vec![
                "admit_harness_report".to_owned(),
                "admit_harness_reprot".to_owned()
            ],
            "single line break must not cut off documented proven-function list (#120 point 8): {multiline_sample:?}"
        );
    }

    // Empty line (paragraph break) MUST stop extraction before unrelated backticked code in the next paragraph:
    let para_break = "Verus-proved predicates: `admit_harness_report`\n\n`unrelated_next_paragraph_ident` runs later.";
    let extracted_para: Vec<String> = extract_documented_proven_functions(para_break)
        .into_iter()
        .map(|(_, short)| short)
        .collect();
    assert_eq!(extracted_para, vec!["admit_harness_report".to_owned()]);

    // End-to-end `check_checkout` verification for Point 8 (`admit_harness_reprot` after a line break MUST be refused)
    // and Point 9 (`## See [Verify](../SKILL.md)` anchor is `#see-verify`, NOT `#see-verifyskillmd`):
    assert_eq!(heading_anchor("See [Verify](../SKILL.md)"), "see-verify");
    assert_eq!(
        heading_anchor("See [Verify](../SKILL.md) and [CI](../../guidelines/chrono-harness-ci.md)"),
        "see-verify-and-ci"
    );

    let tmp = tempfile::tempdir().unwrap();
    let clone_dir = tmp.path().join("kit120");
    openchrono::gates::copy_workspace(&ws, &clone_dir).unwrap();

    let local_ci_path = clone_dir.join("skills/verify/references/local-ci.md");
    let orig_local_ci = fs::read_to_string(&local_ci_path).unwrap();

    // 8b. Typo `admit_harness_reprot` after `and\n` in a plugin skill reference MUST fail `check_checkout`:
    fs::write(
        &local_ci_path,
        format!(
            "{orig_local_ci}\nVerus-proved predicates: `admit_harness_report` and\n`admit_harness_reprot`.\n"
        ),
    )
    .unwrap();
    let err_p8 = check_checkout(&clone_dir).expect_err(
        "misspelled proven function after a line break must fail kit check (#120 point 8)",
    );
    assert!(
        err_p8.contains("admit_harness_reprot"),
        "expected misspelled name in error, got: {err_p8}"
    );

    // 9a. Heading `## See [Verify](../SKILL.md)` linked via `#see-verify` MUST pass `check_checkout`:
    fs::write(
        &local_ci_path,
        format!(
            "{orig_local_ci}\n## See [Verify](../SKILL.md)\n\nJump to [section](#see-verify).\n"
        ),
    )
    .unwrap();
    check_checkout(&clone_dir)
        .expect("heading with Markdown link must match `#see-verify` anchor (#120 point 9)");

    // 9b. Linking to `#see-verifyskillmd` for `## See [Verify](../SKILL.md)` MUST fail `check_checkout`:
    fs::write(
        &local_ci_path,
        format!(
            "{orig_local_ci}\n## See [Verify](../SKILL.md)\n\nJump to [broken](#see-verifyskillmd).\n"
        ),
    )
    .unwrap();
    let err_p9 = check_checkout(&clone_dir).expect_err(
        "`#see-verifyskillmd` including the link target must be rejected (#120 point 9)",
    );
    assert!(
        err_p9.contains("#see-verifyskillmd"),
        "expected broken anchor `#see-verifyskillmd` error, got: {err_p9}"
    );
}

#[test]
fn issue_127_kit_single_name_next_line_code_and_heading_vs_multiline_lists() {
    let ws = workspace_root();

    // 1. Single documented Verus-proved function followed by a newline and inline code starting the next line
    //    (both after a comma in prose AND at the end of a heading) MUST NOT read the next line's code as a function name!
    for single_name_sample in [
        "When a report fails the Verus-proved predicate `admit_harness_report`,\n`openchrono` refuses to mark the check as passed.",
        "When a report fails the Verus-proved predicate `admit_harness_report`\n`openchrono` refuses to mark the check as passed.",
        "## Verus-proved function `admit_harness_report`\n`openchrono` refuses to mark the check as passed.",
        "### The Verus-proved helper `admit_harness_report`,\n`cargo_test_flag` is checked afterwards.",
    ] {
        let extracted: Vec<String> = extract_documented_proven_functions(single_name_sample)
            .into_iter()
            .map(|(_, short)| short)
            .collect();
        assert_eq!(
            extracted,
            vec!["admit_harness_report".to_owned()],
            "code on the line after a single documented function name must not be read as a function name (#127): {single_name_sample:?}"
        );
    }

    // 2. Multiline lists (plural noun, colon, or `and` / `or` / `/` between names) MUST still continue across a single newline!
    for list_sample in [
        "Verus-proved predicates `admit_harness_report`,\n`admit_harness_reprot`.",
        "Verus-proved predicate:\n`admit_harness_report`,\n`admit_harness_reprot`.",
        "Verus-proved predicate `admit_harness_report` and\n`admit_harness_reprot`.",
        "Verus-proved predicate `admit_harness_report` or\n`admit_harness_reprot`.",
        "Verus-proved predicate `admit_harness_report` /\n`admit_harness_reprot`.",
    ] {
        let extracted: Vec<String> = extract_documented_proven_functions(list_sample)
            .into_iter()
            .map(|(_, short)| short)
            .collect();
        assert_eq!(
            extracted,
            vec![
                "admit_harness_report".to_owned(),
                "admit_harness_reprot".to_owned()
            ],
            "multiline list must still extract all documented function names (#120 / #127): {list_sample:?}"
        );
    }

    // 3. End-to-end `check_checkout` verification on a cloned plugin checkout:
    let tmp = tempfile::tempdir().unwrap();
    let clone_dir = tmp.path().join("kit127");
    openchrono::gates::copy_workspace(&ws, &clone_dir).unwrap();
    let local_ci_path = clone_dir.join("skills/verify/references/local-ci.md");
    let orig_local_ci = fs::read_to_string(&local_ci_path).unwrap();

    // 3a. Exact prose example from #127 MUST pass `check_checkout`:
    fs::write(
        &local_ci_path,
        format!(
            "{orig_local_ci}\nWhen a report fails the Verus-proved predicate `admit_harness_report`,\n`openchrono` refuses to mark the check as passed.\n"
        ),
    )
    .unwrap();
    check_checkout(&clone_dir)
        .expect("prose with single Verus-proved predicate followed by `openchrono` on next line must pass kit check (#127)");

    // 3b. Heading ending with function name directly followed by a line starting with code MUST pass `check_checkout`:
    fs::write(
        &local_ci_path,
        format!(
            "{orig_local_ci}\n## Verus-proved function `admit_harness_report`\n`openchrono` refuses to mark the check as passed.\n"
        ),
    )
    .unwrap();
    check_checkout(&clone_dir)
        .expect("heading ending with Verus-proved function followed by `openchrono` on next line must pass kit check (#127)");

    // 3c. Multiline lists (plural noun, colon, and `and`/`or`/`/`) with a misspelled second function MUST still fail `check_checkout`:
    for bad_list in [
        "Verus-proved predicates `admit_harness_report`,\n`admit_harness_reprot`.",
        "Verus-proved predicate:\n`admit_harness_report`,\n`admit_harness_reprot`.",
        "Verus-proved predicate `admit_harness_report` and\n`admit_harness_reprot`.",
        "Verus-proved predicate `admit_harness_report` or\n`admit_harness_reprot`.",
        "Verus-proved predicate `admit_harness_report` /\n`admit_harness_reprot`.",
    ] {
        fs::write(&local_ci_path, format!("{orig_local_ci}\n{bad_list}\n")).unwrap();
        let err = check_checkout(&clone_dir)
            .expect_err("misspelled function in multiline list must still fail kit check (#127)");
        assert!(
            err.contains("admit_harness_reprot"),
            "expected `admit_harness_reprot` in kit check error for {bad_list:?}, got: {err}"
        );
    }
}
