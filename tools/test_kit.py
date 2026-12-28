"""Validate the standalone multi-client OpenChrono plugin bundle and entrypoints."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import kit


class PluginBundleTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="openchrono-kit-")
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name).resolve()
        for name, data in kit.sources().items():
            self.write(name, data)
        root = patch.object(kit, "ROOT", self.root)
        root.start()
        self.addCleanup(root.stop)

    def write(self, name, data):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return path

    def commit(self):
        def run(*args):
            subprocess.run(["git", *args], cwd=self.root, check=True)

        run("init", "-q")
        run("add", "-f", ".")
        run("-c", "user.name=Example", "-c", "user.email=example@example.invalid",
            "commit", "--no-gpg-sign", "--quiet", "-m", "Synthetic plugin")
        return kit.git("rev-parse", "HEAD").strip()

    def test_pure_plugin_rejects_forbidden_host_files(self):
        for forbidden in kit.FORBIDDEN_HOST_PATHS:
            with self.subTest(forbidden=forbidden):
                target = self.root / forbidden
                if forbidden.startswith(".") and "." not in forbidden[1:]:
                    target.mkdir(parents=True, exist_ok=True)
                else:
                    self.write(forbidden, b"forbidden")
                with self.assertRaisesRegex(ValueError, "must not contain"):
                    kit.plugin()
                if target.is_dir():
                    target.rmdir()
                else:
                    target.unlink()

    def test_bilingual_readmes_and_links_are_checked(self):
        original = (self.root / "README.md").read_bytes()
        self.write("README.md", original.replace(b"README.zh.md", b"skills/verify/SKILL.md"))
        with self.assertRaisesRegex(ValueError, "README.zh.md"):
            kit.plugin()
        self.write("README.md", original + b"\n[broken](skills/verify/SKILL.md#missing)\n")
        with self.assertRaisesRegex(ValueError, "missing heading"):
            kit.plugin()
        numbered = original + b"\n## 7. Read, then act\n"
        self.write("README.md", numbered + b"\n[works on GitHub](#7-read-then-act)\n")
        kit.plugin()
        self.write("README.md", numbered + b"\n[broken on GitHub](#7.-read,-then-act)\n")
        with self.assertRaisesRegex(ValueError, "missing heading"):
            kit.plugin()
        self.write("README.md", original)
        impl_skill = (self.root / "skills/implement/SKILL.md").read_bytes()
        self.write(
            "skills/implement/SKILL.md",
            impl_skill.replace(b"../../guidelines/", b"../verify/references/"),
        )
        with self.assertRaisesRegex(ValueError, "guidelines"):
            kit.plugin()
        self.write("skills/implement/SKILL.md", impl_skill)
        bundle = kit.plugin()
        self.assertEqual(len(kit.SKILLS), 8)
        for guideline in kit.GUIDELINES:
            self.assertIn(guideline, bundle)

    def test_reject_invalid_trigger_or_unregistered_skill(self):
        name = "skills/architect/SKILL.md"
        source = (self.root / name).read_bytes()
        self.write(name, source.replace(b"name: architect", b"name: other"))
        with self.assertRaisesRegex(ValueError, "architect"):
            kit.plugin()
        self.write(name, source)
        self.write("skills/unregistered/SKILL.md", b"---\nname: unregistered\ndescription: x\n---\n")
        with self.assertRaisesRegex(ValueError, "unregistered"):
            kit.check_checkout()

    def test_refuse_symlink_in_place_of_a_plugin_file(self):
        guide = self.root / "skills/project-setup/SKILL.md"
        guide.rename(guide.with_name("host.md"))
        guide.symlink_to("host.md")
        with self.assertRaisesRegex(ValueError, "regular file"):
            kit.plugin()
        self.commit()
        with self.assertRaisesRegex(ValueError, "Unexpected entry"):
            kit.plugin("HEAD")

    def test_plugin_export_is_standalone_and_reproducible(self):
        self.write("records/product.md", b"host record only")
        expected = kit.plugin()
        rev = self.commit()
        self.write("skills/whythishappened/SKILL.md", b"uncommitted edit")
        out = self.root / "openchrono-plugin.zip"
        kit.export(out)
        with zipfile.ZipFile(out) as archive:
            self.assertEqual(archive.comment, rev)
            self.assertEqual(archive.namelist(), sorted(expected))
            for forbidden in kit.FORBIDDEN_HOST_PATHS:
                self.assertFalse(any(p == forbidden or p.startswith(forbidden + "/") for p in archive.namelist()))
            archive.extractall(self.root / "extracted")
        extracted = self.root / "extracted"
        for path in ("plugin.json", ".claude-plugin/plugin.json"):
            self.assertEqual(json.loads((extracted / path).read_text())["name"], "openchrono")
        codex_entry, = json.loads((extracted / "plugins/marketplace.json").read_text())["plugins"]
        self.assertEqual(codex_entry["source"], {"source": "local", "path": "./"})
        claude_entry, = json.loads((extracted / ".claude-plugin/marketplace.json").read_text())["plugins"]
        self.assertEqual(claude_entry["source"], "./")
        second = self.root / "second.zip"
        kit.export(second)
        self.assertEqual(out.read_bytes(), second.read_bytes())
        with self.assertRaises(FileExistsError):
            kit.export(out)

    @unittest.skipUnless(os.name == "posix", "Shell entry points require a POSIX host")
    def test_project_entrypoints_preserve_scope_and_outcome(self):
        self.commit()
        impl = self.root / "skills/implement/scripts/check.sh"
        verify = self.root / "skills/verify/scripts/project.sh"
        project = self.root / "another checkout"
        project.mkdir()
        subprocess.run(["git", "init", "-q"], cwd=project, check=True)
        folder = project / "sub directory"
        folder.mkdir()
        driver = project / ".agents/skills/verify/verify"

        def invoke(script, *args, status=1, **environment):
            process = subprocess.run(["sh", script, *args], cwd=folder, capture_output=True,
                                     text=True, timeout=5,
                                     env=dict(os.environ, OPENCHRONO_PROJECT_DISPATCH="") | environment)
            self.assertEqual(process.returncode, status, process.stderr)
            if status == 1:
                self.assertIn("[INPUT-MISSING]", process.stderr)
                self.assertEqual(process.stdout, "")
            return process.stdout.splitlines()

        invoke(impl, "--base", "a b")
        driver.parent.mkdir(parents=True)
        driver.write_text('#!/bin/sh\npwd -P\nprintf "%s\\n" "$@"\nexit 3\n')
        invoke(verify, "plan")
        driver.chmod(0o755)
        self.assertEqual(invoke(impl, "--base", "a b", status=3),
                         [str(folder), "check", "--base", "a b"])
        self.assertEqual(invoke(verify, "explain", "CODE", status=3),
                         [str(folder), "explain", "CODE"])
        invoke(verify, "plan", GIT_DIR=str(self.root / ".git"))
        invoke(verify, "plan", GIT_WORK_TREE=str(self.root))
        invoke(verify, "plan", OPENCHRONO_PROJECT_DISPATCH="1")
        real = driver.rename(project / "other")
        driver.symlink_to(real)
        invoke(impl)
        driver.unlink()
        real.rename(driver)
        parent = driver.parent.rename(project / "elsewhere")
        driver.parent.symlink_to(parent, target_is_directory=True)
        invoke(verify)
