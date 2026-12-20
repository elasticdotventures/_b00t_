"""Exercise an installed CLI or a PR build from a clean downstream profile."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch


class ExecutiveProfile(unittest.TestCase):
    def setUp(self):
        self.case = json.loads(
            (Path(__file__).parent / "fixtures/executive_profile.json").read_text()
        )
        self.binary = shutil.which(os.environ.get("B00T_TEST_BINARY", "b00t"))
        self.assertIsNotNone(self.binary, "set B00T_TEST_BINARY to a built b00t-cli")
        self.binary = str(Path(self.binary).absolute())
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.home = Path(temporary.name)
        # Keep doctor probes from resolving the caller's git, shell or curl.
        self.bin = self.home / "empty-bin"
        self.bin.mkdir()
        self.stores = {}
        for name, relative in self.case["stores"].items():
            store = self.home / relative
            store.mkdir(parents=True)
            self.stores[name] = store
            role = self.case["role"]
            (store / f"{role}.role.toml").write_text(
                f'[b00t]\nname = "{role}"\ntype = "role"\nhint = "{name}"\n'
                f'depends_on = ["{name}.cli"]\nentangled_cli = ["{name}.cli"]\n'
            )
            (store / f"{name}.cli.toml").write_text(
                f'[b00t]\nname = "{name}"\ntype = "cli"\nhint = "{name}"\n'
            )
            (store / "AGENT.md").touch()
            (store / "datums").mkdir()
            (store / "datums" / f"{role}-{name}.tomllmd").touch()
            agents = store.parent / "AGENTS"
            agents.mkdir()
            (agents / f"--role={name}.md").touch()
            (agents / f"--role={role}.md").write_text(f"Selected supplement {name}")
        self.cwd = self.stores["project"].parent / "nested"
        self.cwd.mkdir()

    def cli(self, *args, cwd=None, success=True, **env):
        result = subprocess.run(
            [self.binary, *args],
            cwd=cwd or self.cwd,
            env={"HOME": str(self.home), "PATH": str(self.bin), **env},
            capture_output=True, text=True, timeout=30,
        )
        if success:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0, result.stdout)
        return result.stdout

    def manifest(self, *args, **kwargs):
        data = json.loads(self.cli(
            *args, "blessing", "--manifest", "--role", self.case["role"],
            "--format=json", **kwargs,
        ))
        return [entry["skill"] for entry in data["required"]]

    def test_shipped_executive_has_prerequisites(self):
        root = Path(__file__).resolve().parents[2] / "_b00t_"
        self.assertTrue(set(self.case["required"]).issubset(self.manifest("-p", str(root))))

    def test_home_role_from_neutral_directory(self):
        data = json.loads(self.cli("whoami", "--json", "--capabilities",
                                   _B00T_ROLE=self.case["role"].upper(), cwd=self.home))
        self.assertEqual(data["role"], self.case["role"])
        self.assertEqual(data["capabilities"][0]["reference"], "home.cli")

    def test_home_checkout_is_not_a_profile_for_sibling_projects(self):
        # Cloning the repository into ~/_b00t_ must not shadow ~/.b00t/_b00t_.
        checkout = self.home / "_b00t_"
        checkout.mkdir()
        (checkout / ".git").mkdir()
        shutil.copytree(self.stores["custom"], checkout / "_b00t_")
        sibling = self.home / "sibling"
        sibling.mkdir()
        self.assertEqual(self.manifest(cwd=sibling), ["home.cli"])
        self.assertIn("home.cli", self.cli("whoami", "--role", self.case["role"], cwd=sibling))
        self.assertEqual(self.manifest(cwd=checkout), ["custom.cli"])
        self.assertEqual(self.manifest("-p", str(self.stores["project"]), cwd=sibling),
                         ["project.cli"])

    def test_blessing_precedence(self):
        self.assertEqual(self.manifest(cwd=self.home), ["home.cli"])
        self.assertEqual(self.manifest(), ["project.cli"])
        self.assertEqual(
            self.manifest(_B00T_Path=str(self.stores["custom"])), ["custom.cli"]
        )
        self.assertEqual(
            self.manifest("--path", "~/isolated/datums", _B00T_Path=str(self.stores["legacy"])),
            ["custom.cli"],
        )

    def test_missing_explicit_store_does_not_authorize_from_home(self):
        for flags in [("-p", "missing"), ("-pmissing",), ("--path=missing",)]:
            with self.subTest(flags=flags):
                self.cli(*flags, "blessing", "--manifest", success=False)

    def test_missing_capabilities_store_cannot_fall_back_to_legacy(self):
        self.cli("-p", "missing", "whoami", "--json", "--capabilities",
                 "--role", self.case["role"], success=False)

    def test_missing_compact_store_cannot_fall_back_to_legacy(self):
        self.cli("-pmissing", "whoami", "--role", self.case["role"], success=False)

    def test_human_output_uses_the_selected_store(self):
        store = self.stores["custom"]
        result = self.cli("-p", str(store), "whoami", "--role", self.case["role"],
                          "--capabilities", "--full", cwd=self.stores["project"].parent)
        self.assertIn("Selected supplement custom", result)
        self.assertNotIn("Selected supplement project", result)
        self.assertIn(f'{self.case["role"]}-custom', result)
        self.assertNotIn(f'{self.case["role"]}-legacy', result)

    def test_empty_capabilities_store_cannot_inherit_project_tools(self):
        git_dir = self.cwd.parent / ".git"
        git_dir.mkdir()
        (git_dir / "🥾.tomllmd").touch()
        store = self.home / "empty"
        store.mkdir()
        data = json.loads(self.cli("-p", str(store), "whoami", "--json", "--capabilities",
                                   "--role", self.case["role"]))
        self.assertEqual(data["capabilities"], [])

    def test_supplements_follow_selected_store(self):
        roles = self.cli("-p", str(self.stores["custom"]), "blessing", "--list-roles")
        self.assertIn("custom (AGENTS/ supplement)", roles)
        self.assertNotIn("home (AGENTS/ supplement)", roles)
        relative = self.cli("-p", ".", "blessing", "--list-roles", cwd=self.stores["custom"])
        self.assertEqual(relative, roles)
        alias = self.home / "alias"
        alias.symlink_to(self.stores["custom"], target_is_directory=True)
        for path in ("datums/..", str(alias)):
            with self.subTest(path=path):
                result = self.cli("-p", path, "blessing", "--list-roles", cwd=self.stores["custom"])
                self.assertEqual(result, roles)

    def test_selected_role_cannot_inherit_a_missing_tool(self):
        git_dir = self.cwd.parent / ".git"
        git_dir.mkdir()
        (git_dir / "🥾.tomllmd").touch()
        store = self.stores["custom"]
        role = self.case["role"]
        shutil.copyfile(self.stores["project"] / f"{role}.role.toml", store / f"{role}.role.toml")
        data = json.loads(self.cli("-p", str(store), "whoami", "--json", "--capabilities",
                                   "--role", role))
        self.assertEqual(data["capabilities"][0]["status"], "missing")

    def test_profile_checks_do_not_run_host_path_probes(self):
        host_bin = self.home / "host-bin"
        host_bin.mkdir()
        for command in ("bash", "sh", "curl", "git"):
            probe = host_bin / command
            probe.write_text('#!/bin/sh\n: > "$HOME/ran-host-command"\nexit 1\n')
            probe.chmod(0o700)
        with patch.dict(os.environ, {"PATH": str(host_bin)}):
            self.cli("whoami", "--json", "--capabilities", "--role", self.case["role"])
        self.assertFalse((self.home / "ran-host-command").exists())

    def test_capabilities_are_part_of_one_document(self):
        data = json.loads(self.cli("whoami", "--json", "--capabilities", "--role", self.case["role"]))
        self.assertEqual(data["capabilities"][0]["reference"], "project.cli")
        self.assertEqual(data["capabilities"][0]["status"], "ready")

    def test_dashboard_is_part_of_one_document(self):
        data = json.loads(self.cli("whoami", "--json", "--dashboard"))
        self.assertTrue(data["dashboard"][0]["items"])

    def test_codex_identity_and_override(self):
        env = {"CODEX_THREAD_ID": self.case["thread"]}
        identity = json.loads(self.cli("whoami", "--json", **env))
        self.assertEqual(identity["agent"], self.case["agent"])
        explicit = json.loads(self.cli("whoami", "--json", **env, _B00T_Agent=self.case["override"]))
        self.assertEqual(explicit["agent"], self.case["override"])


if __name__ == "__main__":
    unittest.main()
