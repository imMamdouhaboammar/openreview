#!/usr/bin/env python3
"""
Test suite for openreview-orchestrator skill.
Tests intent routing, DAG compilation, review format validation, and safety invariants.
"""

from pathlib import Path
import re
import subprocess
import sys
import unittest

BASE_DIR = Path(__file__).resolve().parents[1]
SCRIPTS_DIR = BASE_DIR / "scripts"
sys.path.insert(0, str(SCRIPTS_DIR))

from orchestrate import classify_intent, build_dag  # noqa: E402
from format_review import format_finding, validate_review_markdown  # noqa: E402


class TestOrchestrator(unittest.TestCase):
    def test_classify_intent_review(self):
        self.assertEqual(classify_intent("Please review PR #12 for memory leaks"), "REVIEW")
        self.assertEqual(classify_intent("Audit the latest changes in branch feature"), "REVIEW")
        self.assertEqual(classify_intent("@openreview review"), "REVIEW")

    def test_classify_intent_fix(self):
        self.assertEqual(classify_intent("@openreview fix the missing input validation"), "FIX")
        self.assertEqual(classify_intent("remediate the failing test in users.rs"), "FIX")
        self.assertEqual(classify_intent("patch this buffer overflow"), "FIX")

    def test_classify_intent_investigate(self):
        self.assertEqual(classify_intent("Why did this test fail suddenly?"), "INVESTIGATE")
        self.assertEqual(classify_intent("Minimize this large JSON crash reproducer with ddmin"), "INVESTIGATE")
        self.assertEqual(classify_intent("Isolate the regression in the auth module"), "INVESTIGATE")

    def test_classify_intent_config(self):
        self.assertEqual(classify_intent("Verify openreview config and sandbox setup"), "VERIFY_CONFIG")
        self.assertEqual(classify_intent("Audit invariants in openreview.config.json"), "VERIFY_CONFIG")

    def test_dag_structure_review(self):
        dag = build_dag("REVIEW", "owner/repo", 42)
        self.assertEqual(dag["mode"], "REVIEW")
        self.assertEqual(dag["sandbox"], "read_only")
        self.assertEqual(dag["publish_permission"], "read")
        actions = [s["action"] for s in dag["steps"]]
        self.assertIn("fetch_diff", actions)
        self.assertIn("classify_findings", actions)

    def test_dag_structure_fix(self):
        dag = build_dag("FIX", "owner/repo", 42)
        self.assertEqual(dag["mode"], "FIX")
        self.assertEqual(dag["sandbox"], "writable_ephemeral")
        self.assertEqual(dag["publish_permission"], "write")
        actions = [s["action"] for s in dag["steps"]]
        self.assertIn("check_authorization", actions)
        self.assertIn("verification_gate", actions)

    def test_format_finding_canonical(self):
        finding = format_finding(
            severity="BLOCKER",
            category="Security",
            title="SQL Injection",
            file_path="src/db.rs",
            line=42,
            why="Unescaped query parameters can execute arbitrary SQL.",
            suggestion="let q = sqlx::query!(\"SELECT * FROM users WHERE id = $1\", id);"
        )
        self.assertIn("🔴 **Security: SQL Injection**", finding)
        self.assertIn("Line 42 in `src/db.rs`", finding)
        self.assertIn("```suggestion", finding)
        
        errors = validate_review_markdown(finding)
        self.assertEqual(errors, [])

    def test_validate_review_detects_missing_badge(self):
        bad_review = "This looks like a bug on line 12."
        errors = validate_review_markdown(bad_review)
        self.assertTrue(any("Missing required severity badge" in e for e in errors))

    def test_skill_manifest_exists(self):
        skill_md = BASE_DIR / "SKILL.md"
        self.assertTrue(skill_md.exists())
        content = skill_md.read_text(encoding="utf-8")
        self.assertIn("name: openreview-orchestrator", content)
        self.assertIn("Operating Modes & System DAG", content)
        self.assertIn("Review Taxonomy & Feedback Standards", content)


class TestDistributedComposeTemplates(unittest.TestCase):
    """Distributed Compose templates must satisfy the daemon startup contract
    enforced by the root docker-compose.yml, Config::validate_for_serve and
    validate_isolated_docker_backend (dedicated rootless backend, shared
    workspace, persistent /data, mandatory fail-closed service inputs)."""

    REPO_ROOT = Path(__file__).resolve().parents[3]
    TEMPLATES = (
        REPO_ROOT / "skills/openreview/assets/docker-compose.openreview.yml",
        REPO_ROOT / "skills/openreview-orchestrator/assets/docker-compose.openreview.yml",
    )

    @staticmethod
    def _env_entries(text):
        entries = {}
        for match in re.finditer(r"^\s*-\s*([A-Z][A-Z0-9_]*)=(.*)$", text, re.MULTILINE):
            entries[match.group(1)] = match.group(2)
        return entries

    def _template_texts(self):
        texts = []
        for path in self.TEMPLATES:
            self.assertTrue(path.exists(), f"missing distributed template: {path}")
            texts.append(path.read_text(encoding="utf-8"))
        return texts

    def test_templates_match_each_other(self):
        texts = self._template_texts()
        self.assertEqual(texts[0], texts[1], "vendored Compose template copies diverged")

    def test_templates_provision_every_root_env_input(self):
        root = (self.REPO_ROOT / "docker-compose.yml").read_text(encoding="utf-8")
        root_keys = set(self._env_entries(root))
        for text in self._template_texts():
            missing = root_keys - set(self._env_entries(text))
            self.assertEqual(missing, set(), f"template omits root Compose inputs: {missing}")

    def test_templates_fail_closed_on_mandatory_inputs(self):
        for text in self._template_texts():
            env = self._env_entries(text)
            self.assertIn(":?", env["JOB_API_TOKEN"])
            self.assertIn(":?", env["SANDBOX_WORKSPACE_DIR"])
            self.assertRegex(
                text,
                r"\$\{SANDBOX_DOCKER_SOCKET:\?[^}]*\}:/run/openreview/docker\.sock",
            )

    def test_templates_use_isolated_rootless_backend(self):
        for text in self._template_texts():
            env = self._env_entries(text)
            self.assertEqual(env["DOCKER_HOST"], "unix:///run/openreview/docker.sock")
            mounts = "\n".join(
                line for line in text.splitlines() if not line.lstrip().startswith("#")
            )
            self.assertNotIn("/var/run/docker.sock", mounts)
            # Daemon and service must see the workspace at the same absolute path.
            self.assertRegex(
                text,
                r"\$\{SANDBOX_WORKSPACE_DIR:\?[^}]*\}:\$\{SANDBOX_WORKSPACE_DIR:\?[^}]*\}",
            )

    def test_templates_persist_job_data_and_bind_loopback_only(self):
        for text in self._template_texts():
            self.assertIn("openreview_data:/data", text)
            self.assertRegex(text, r"(?m)^volumes:\s*\n\s+openreview_data:")
            self.assertIn("127.0.0.1:3000:3000", text)


if __name__ == "__main__":
    unittest.main()
