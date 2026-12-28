"""Validate or export the standalone OpenChrono multi-client plugin from HEAD."""

import argparse
import io
import json
from pathlib import Path
import posixpath
import re
import subprocess
import zipfile


ROOT = Path(__file__).resolve().parents[1]
FORBIDDEN_HOST_PATHS = (".agents", ".claude", "AGENTS.md", "CLAUDE.md", ".openchrono")
SKILLS = (
    "project-setup",
    "architect",
    "interrogate",
    "implement",
    "verify",
    "whythishappened",
    "deploy-local",
    "ship-change",
)
MANIFESTS = (
    "plugin.json",
    ".claude-plugin/plugin.json",
    ".claude-plugin/marketplace.json",
    "plugins/marketplace.json",
)
GUIDELINES = (
    "guidelines/engineering-guidelines.md",
    "guidelines/standard-patterns.md",
    "guidelines/delivery-and-ops.md",
    "guidelines/chrono-harness-ci.md",
)
SAMPLE_BACKEND = (
    "skills/verify/examples/chrono-harness-backend/.gitignore",
    "skills/verify/examples/chrono-harness-backend/README.md",
    "skills/verify/examples/chrono-harness-backend/Cargo.toml",
    "skills/verify/examples/chrono-harness-backend/Cargo.lock",
    "skills/verify/examples/chrono-harness-backend/rust-toolchain.toml",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/.gitignore",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/FILEMAP.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/backend-gates.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/ci/check.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/ci/github.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/config.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/judges.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/pr-policy.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/projects.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/rules.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/verification/run_backend_gates.sh",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/workflow.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/worktree.json",
    "skills/verify/examples/chrono-harness-backend/crates/policy/Cargo.toml",
    "skills/verify/examples/chrono-harness-backend/crates/policy/src/lib.rs",
    "skills/verify/examples/chrono-harness-backend/crates/policy/tests/policy_test.rs",
    "skills/verify/examples/chrono-harness-backend/crates/adapter/Cargo.toml",
    "skills/verify/examples/chrono-harness-backend/crates/adapter/src/lib.rs",
    "skills/verify/examples/chrono-harness-backend/crates/adapter/src/receipt_policy.rs",
    "skills/verify/examples/chrono-harness-backend/crates/adapter/tests/adapter_test.rs",
)
FILES = (
    "LICENSE",
    "README.md",
    "README.zh.md",
    *MANIFESTS,
    *GUIDELINES,
    *(f"skills/{name}/SKILL.md" for name in SKILLS),
    "skills/interrogate/references/change-review.md",
    "skills/implement/scripts/check.sh",
    "skills/verify/references/local-ci.md",
    "skills/verify/references/registered-proofs.md",
    "skills/verify/examples/verus/remaining.rs",
    "skills/verify/examples/verus/reservation.rs",
    "skills/verify/scripts/verus.sh",
    "skills/verify/scripts/project.sh",
    "skills/verify/scripts/local_ci.py",
    "skills/verify/scripts/ci_plan.py",
    "skills/verify/scripts/ci_process.py",
    "skills/verify/scripts/discover.py",
    "skills/verify/scripts/outcomes.py",
    "skills/verify/scripts/harness.py",
    "skills/verify/scripts/backend_gates.py",
    "skills/whythishappened/references/online.md",
    "skills/whythishappened/scripts/chrono_logs.py",
    "skills/deploy-local/references/chrono-cd.md",
    "skills/deploy-local/scripts/rehearse.sh",
    *SAMPLE_BACKEND,
)


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def sources(rev=None):
    """Read exact regular files from the working tree or a fixed Git commit."""
    if rev is None:
        for forbidden in FORBIDDEN_HOST_PATHS:
            if (ROOT / forbidden).exists() or (ROOT / forbidden).is_symlink():
                raise ValueError(f"Plugin repository must not contain host file or directory: {forbidden}")
        for path in FILES:
            file = ROOT / path
            if file.resolve() != file or not file.is_file():
                raise ValueError(f"Expected regular file: {path}")
        return {path: (ROOT / path).read_bytes() for path in FILES}

    for row in git("ls-tree", "-z", rev, "--", *FORBIDDEN_HOST_PATHS).split(b"\0"):
        if row:
            raise ValueError(f"Committed revision contains forbidden host path: {row.decode()}")
    blobs = {}
    for row in git("ls-tree", "-rz", rev, "--", *FILES).split(b"\0"):
        if row:
            meta, path = row.decode().split("\t", 1)
            mode, kind, oid = meta.split()
            if path not in FILES or kind != "blob" or mode not in {"100644", "100755"}:
                raise ValueError(f"Unexpected entry: {path}")
            blobs[path] = git("cat-file", "blob", oid)
    missing = set(FILES) - blobs.keys()
    if missing:
        raise ValueError(f"Missing committed files: {sorted(missing)}")
    return blobs


def heading_anchor(heading):
    """Return the anchor GitHub gives a heading: lowercase, no punctuation, spaces as hyphens."""
    return re.sub(r"[^\w\- ]", "", heading.strip().lower()).replace(" ", "-")


def check_links(files):
    """Check relative Markdown links and anchors across the plugin bundle."""
    for path, content in files.items():
        if not path.endswith(".md"):
            continue
        page = re.sub(r"```.*?```", "", content.decode(), flags=re.S)
        for href in re.findall(r"\]\(([^)]+)\)", page):
            if href.startswith(("https://", "http://")):
                continue
            dest, _, anchor = href.partition("#")
            target = posixpath.normpath(posixpath.join(posixpath.dirname(path), dest)) if dest else path
            if target not in files:
                raise ValueError(f"{path}: link outside plugin or missing file: {href}")
            if anchor:
                headings = re.findall(r"^#+ (.+)$", files[target].decode(), re.M)
                if anchor not in [heading_anchor(h) for h in headings]:
                    raise ValueError(f"{path}: missing heading: {href}")


def check_manifests(files):
    root_manifest = json.loads(files["plugin.json"].decode())
    claude_manifest = json.loads(files[".claude-plugin/plugin.json"].decode())
    claude_mp = json.loads(files[".claude-plugin/marketplace.json"].decode())
    codex_mp = json.loads(files["plugins/marketplace.json"].decode())

    if root_manifest.get("$schema") != "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json":
        raise ValueError("plugin.json must declare the Agent Plugins 1.0.0 $schema")
    version = root_manifest.get("version")
    if root_manifest.get("name") != "openchrono" or not isinstance(version, str) or not version:
        raise ValueError("plugin.json must declare name 'openchrono' and a version string")
    if claude_manifest.get("name") != "openchrono" or claude_manifest.get("version") != version:
        raise ValueError(".claude-plugin/plugin.json must match plugin.json name and version")
    claude_plugins = claude_mp.get("plugins")
    if not isinstance(claude_plugins, list) or len(claude_plugins) != 1:
        raise ValueError(".claude-plugin/marketplace.json must declare one openchrono plugin")
    if claude_plugins[0].get("name") != "openchrono" or claude_plugins[0].get("source") != "./":
        raise ValueError(".claude-plugin/marketplace.json must target root './'")
    codex_plugins = codex_mp.get("plugins")
    if not isinstance(codex_plugins, list) or len(codex_plugins) != 1:
        raise ValueError("plugins/marketplace.json must declare one openchrono plugin")
    if codex_plugins[0].get("name") != "openchrono" or codex_plugins[0].get("source") != {
        "source": "local",
        "path": "./",
    }:
        raise ValueError("plugins/marketplace.json must target local root './'")


def check_skills(files):
    readme_en = files["README.md"].decode()
    readme_zh = files["README.zh.md"].decode()
    if "[简体中文](README.zh.md)" not in readme_en:
        raise ValueError("README.md must link to README.zh.md")
    if "[English](README.md)" not in readme_zh:
        raise ValueError("README.zh.md must link to README.md")
    if "https://github.com/chrono-harness/chrono-harness-main" not in readme_en:
        raise ValueError("README.md must link to Chrono Harness")
    if "https://github.com/chrono-harness/chrono-harness-main" not in readme_zh:
        raise ValueError("README.zh.md must link to Chrono Harness")
    for guideline in GUIDELINES:
        if f"]({guideline})" not in readme_en or f"]({guideline})" not in readme_zh:
            raise ValueError(f"{guideline}: missing shared guideline link in README.md or README.zh.md")
    for name in SKILLS:
        path = f"skills/{name}/SKILL.md"
        text = files[path].decode()
        if not re.match(rf"---\nname: {name}\ndescription: \S[^\n]*\n---\n", text):
            raise ValueError(f"{name}: expected matching name and single-line description")
        if f"]({path})" not in readme_en or f"]({path})" not in readme_zh:
            raise ValueError(f"{name}: missing workflow link in README.md or README.zh.md")
        if "../../guidelines/" not in text:
            raise ValueError(f"{name}: expected reference to shared ../../guidelines/")


def plugin(rev=None):
    """Build and validate the root-level multi-client plugin file map."""
    files = sources(rev)
    check_manifests(files)
    check_skills(files)
    check_links(files)
    return files


def check_checkout():
    names = {p.parent.name for p in (ROOT / "skills").glob("*/SKILL.md")}
    if names != set(SKILLS):
        raise ValueError(f"Review skill list: {sorted(names ^ set(SKILLS))}")
    return plugin()


def export(output):
    rev = git("rev-parse", "--verify", "HEAD^{commit}").decode().strip()
    files = plugin(rev)
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as archive:
        archive.comment = rev.encode()
        for name, content in sorted(files.items()):
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            mode = 0o100755 if name.endswith(".sh") else 0o100644
            entry.external_attr = mode << 16
            archive.writestr(entry, content, compress_type=zipfile.ZIP_DEFLATED)
    with output.open("xb") as stream:
        stream.write(buffer.getvalue())
    print(f"Exported {len(files)} plugin files from {rev} to {output}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("check", help="validate the plugin repository without writing files")
    commands.add_parser("export", help="export HEAD as a standalone plugin ZIP").add_argument("output", type=Path)
    commands.add_parser("plugin", help="alias for export").add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        if args.command in ("export", "plugin"):
            export(args.output)
        else:
            files = check_checkout()
            print(f"Checked {len(SKILLS)} workflows, {len(MANIFESTS)} plugin manifests and {len(files)} plugin files")
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        parser.exit(1, f"kit: {exc}\n")


if __name__ == "__main__":
    main()
