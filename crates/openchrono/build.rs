//! Compile-time Git metadata forwarder for `openchrono --version`.
#![allow(
    clippy::collapsible_if,
    reason = "Rust 2024 let-chain suggestions (`if let ... && ...`) are outside the pinned tree-sitter-verus 0.23.2 grammar"
)]

use std::env;
use std::path::Path;
use std::process::Command;

// verus-boundary f42998650d95dd6acd932195a7860e992fbf8077197acaa9bfe35a07cad23c96 mechanical: reads compile-time Git HEAD short SHA, iterates Git ref paths, checks crate worktree status and writes raw strings via cargo:rustc-env.
fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed=GITHUB_REF");

    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let github_ref = env::var("GITHUB_REF").unwrap_or_default();

    let git_out = |args: &[&str]| -> Option<String> {
        let out = Command::new("git")
            .args(args)
            .current_dir(&manifest_dir)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .output()
            .ok()?;
        if out.status.success() {
            Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        } else {
            None
        }
    };

    for git_rel in ["HEAD", "logs/HEAD"] {
        if let Some(p) = git_out(&["rev-parse", "--git-path", git_rel]) {
            let full = Path::new(&manifest_dir).join(&p);
            if full.exists() {
                println!("cargo:rerun-if-changed={}", full.display());
            }
        }
    }
    if let Some(common) = git_out(&["rev-parse", "--git-common-dir"]) {
        let base = Path::new(&manifest_dir).join(common);
        for sub in ["packed-refs", "refs/tags"] {
            let target = base.join(sub);
            if target.exists() {
                println!("cargo:rerun-if-changed={}", target.display());
            }
        }
    }

    let mut head_short = String::new();
    let mut crate_tree = String::new();
    let mut tag_tree = String::new();
    let mut crate_clean = "false";

    if let Some(top) = git_out(&["rev-parse", "--show-toplevel"]) {
        let top_canon = Path::new(&top)
            .canonicalize()
            .unwrap_or_else(|_| Path::new(&top).to_path_buf());
        let man_canon = Path::new(&manifest_dir)
            .canonicalize()
            .unwrap_or_else(|_| Path::new(&manifest_dir).to_path_buf());
        let rel_crate = man_canon
            .strip_prefix(&top_canon)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let tree_suffix = if rel_crate.is_empty() {
            String::new()
        } else {
            format!(":{rel_crate}")
        };

        head_short = git_out(&["rev-parse", "--short=7", "HEAD"]).unwrap_or_default();
        let head_spec = format!("HEAD{tree_suffix}");
        crate_tree = git_out(&["rev-parse", "--verify", "-q", &head_spec]).unwrap_or_default();
        let tag_spec = format!("refs/tags/v{pkg_ver}{tree_suffix}");
        tag_tree = git_out(&["rev-parse", "--verify", "-q", &tag_spec]).unwrap_or_default();

        let status_path = if rel_crate.is_empty() {
            "."
        } else {
            rel_crate.as_str()
        };
        if let Ok(st) = Command::new("git")
            .args(["status", "--porcelain=v1", "--", status_path])
            .current_dir(&top_canon)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .output()
        {
            if st.status.success() && st.stdout.iter().all(u8::is_ascii_whitespace) {
                crate_clean = "true";
            }
        }
    }

    println!("cargo:rustc-env=OPENCHRONO_BUILD_HEAD_SHORT={head_short}");
    println!("cargo:rustc-env=OPENCHRONO_BUILD_CRATE_TREE={crate_tree}");
    println!("cargo:rustc-env=OPENCHRONO_BUILD_TAG_TREE={tag_tree}");
    println!("cargo:rustc-env=OPENCHRONO_BUILD_CRATE_CLEAN={crate_clean}");
    println!("cargo:rustc-env=OPENCHRONO_BUILD_GITHUB_REF={github_ref}");
}
