//! Integration and counterexample tests for `openchrono kit`, `openchrono verus`
//! and `openchrono rehearse`.

use openchrono::kit::{
    FORBIDDEN_HOST_PATHS, GUIDELINES, SKILLS, check_checkout, export_plugin, load_plugin_sources,
    parse_zip_archive, validate_plugin,
};
use openchrono::rehearse::{
    RehearseMode, is_integrated_docker_builder, is_loopback_port_binding, parse_rehearse_args,
    validate_compose_model,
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
}
