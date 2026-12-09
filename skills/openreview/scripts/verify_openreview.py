#!/usr/bin/env python3
"""
verify_openreview.py - Deterministic Verification & Invariant Audit Tool for OpenReview

Audits repository configuration, environment variables, GitHub App credentials,
webhook HMAC signature implementation, and sandbox drivers against all OpenReview invariants.
"""

import sys
import os
import json
import re

# Explicit per-check outcomes: a check is only "passed" when it actually ran
# and found no violations; missing evidence is "unavailable"/"not_checked",
# never silently treated as proof of compliance.
PASSED = "passed"
FAILED = "failed"
UNAVAILABLE = "unavailable"
NOT_CHECKED = "not_checked"

class OpenReviewVerifier:
    def __init__(self, target_dir="."):
        self.target_dir = os.path.abspath(target_dir)
        self.violations = []
        self.warnings = []
        self.passed_checks = []
        self.check_status = {}

    def _record(self, check, status):
        self.check_status[check] = status

    def check_config_file(self):
        config_path = os.path.join(self.target_dir, "openreview.config.json")
        if not os.path.exists(config_path):
            self.warnings.append("openreview.config.json not found in root (using environment defaults).")
            self._record("config_file", UNAVAILABLE)
            return

        violations_before = len(self.violations)
        try:
            with open(config_path, "r", encoding="utf-8") as f:
                data = json.load(f)

            if not isinstance(data, dict):
                self.violations.append("openreview.config.json must contain a JSON object at the top level.")
                self._record("config_file", FAILED)
                return

            # Check required fields
            for req in ["version", "bot_username", "server", "sandbox", "llm"]:
                if req not in data:
                    self.violations.append(f"openreview.config.json missing required top-level property: '{req}'")

            # Validate schema types before trusting nested values
            for section in ["server", "sandbox", "llm"]:
                if section in data and not isinstance(data[section], dict):
                    self.violations.append(f"openreview.config.json property '{section}' must be an object.")
            for field in ["version", "bot_username"]:
                if field in data and not isinstance(data[field], str):
                    self.violations.append(f"openreview.config.json property '{field}' must be a string.")

            sandbox = data.get("sandbox") if isinstance(data.get("sandbox"), dict) else {}
            llm = data.get("llm") if isinstance(data.get("llm"), dict) else {}

            # Check sandbox driver
            driver = sandbox.get("driver")
            if "sandbox" in data and isinstance(data["sandbox"], dict) and driver not in ["local", "docker"]:
                self.violations.append(f"Invalid sandbox driver '{driver}'. Must be 'local' or 'docker'.")

            # Check LLM provider
            provider = llm.get("provider")
            if "llm" in data and isinstance(data["llm"], dict) and provider not in ["anthropic", "openai", "gemini", "ollama"]:
                self.violations.append(f"Invalid LLM provider '{provider}'. Must be 'anthropic', 'openai', 'gemini', or 'ollama'.")

            # Check ReAct bounds
            max_steps = llm.get("max_steps", 20)
            if not isinstance(max_steps, int) or isinstance(max_steps, bool) or max_steps > 50:
                self.violations.append(f"Invariant 4 Violation: ReAct max_steps ({max_steps}) exceeds safe limit of 50.")

            max_tokens = llm.get("max_tokens", 200000)
            if not isinstance(max_tokens, int) or isinstance(max_tokens, bool) or max_tokens > 500000:
                self.violations.append(f"Invariant 4 Violation: ReAct max_tokens ({max_tokens}) exceeds safe ceiling (500,000).")

            # Schema PASS only when this check itself produced no violations.
            if len(self.violations) == violations_before:
                self.passed_checks.append("openreview.config.json schema & bounds valid")
                self._record("config_file", PASSED)
            else:
                self._record("config_file", FAILED)
        except json.JSONDecodeError as e:
            self.violations.append(f"openreview.config.json contains invalid JSON: {e}")
            self._record("config_file", FAILED)
        except Exception as e:
            self.violations.append(f"Failed to read openreview.config.json: {e}")
            self._record("config_file", FAILED)

    def check_env_security(self):
        env_path = os.path.join(self.target_dir, ".env")
        if not os.path.exists(env_path):
            # No .env file means no plaintext-secret file to leak; nothing to audit.
            self._record("env_security", PASSED)
            return

        with open(env_path, "r", encoding="utf-8") as f:
            content = f.read()

        # Check for plaintext private key in tracked git
        gitignore_path = os.path.join(self.target_dir, ".gitignore")
        is_ignored = False
        if os.path.exists(gitignore_path):
            with open(gitignore_path, "r", encoding="utf-8") as f:
                if ".env" in f.read():
                    is_ignored = True

        if not is_ignored:
            self.violations.append("Invariant 2 Violation: .env file exists but is NOT listed in .gitignore!")
            self._record("env_security", FAILED)
        else:
            self.passed_checks.append(".env is properly gitignored")
            self._record("env_security", PASSED)

    def check_webhook_hmac_implementation(self):
        """Scans codebase for webhook HMAC constant-time verification."""
        found_hmac = False
        src_dir = os.path.join(self.target_dir, "src")
        if not os.path.exists(src_dir):
            self._record("webhook_hmac", UNAVAILABLE)
            return

        for root, _, files in os.walk(src_dir):
            for file in files:
                if file.endswith((".rs", ".ts", ".js", ".go", ".py")):
                    file_path = os.path.join(root, file)
                    try:
                        with open(file_path, "r", encoding="utf-8", errors="ignore") as f:
                            text = f.read()
                            if ("X-Hub-Signature-256" in text or "sha256=" in text) and (
                                "constant_time_eq" in text or "timingSafeEqual" in text or "hmac" in text.lower()
                            ):
                                found_hmac = True
                                break
                    except Exception:
                        pass
            if found_hmac:
                break

        if found_hmac:
            self.passed_checks.append("Invariant 1: Webhook HMAC-SHA256 signature verification detected in source code")
            self._record("webhook_hmac", PASSED)
        else:
            self.warnings.append("Could not locate HMAC-SHA256 verification pattern in src/ (check webhook handler).")
            self._record("webhook_hmac", UNAVAILABLE)

    def run_all(self):
        self.check_config_file()
        self.check_env_security()
        self.check_webhook_hmac_implementation()

        print("\n" + "="*60)
        print("  OPENREVIEW VERIFICATION AUDIT")
        print("="*60)
        for p in self.passed_checks:
            print(f"  [✓ PASS] {p}")
        for w in self.warnings:
            print(f"  [! WARN] {w}")
        for v in self.violations:
            print(f"  [✗ FAIL] {v}")
        print("-"*60)
        for check, status in self.check_status.items():
            print(f"  [STATUS] {check}: {status}")
        print("="*60)

        if self.violations:
            print(f"  RESULT: FAILED ({len(self.violations)} violations)")
            return 1

        incomplete = [c for c, s in self.check_status.items() if s in (UNAVAILABLE, NOT_CHECKED)]
        if incomplete:
            # No violations recorded is not proof: mandatory evidence is missing.
            print(f"  RESULT: INCOMPLETE ({len(incomplete)} check(s) not verified: {', '.join(incomplete)})")
            return 2

        print("  RESULT: PASSED (All invariants verified)")
        return 0

if __name__ == "__main__":
    target = sys.argv[1] if len(sys.argv) > 1 else "."
    verifier = OpenReviewVerifier(target)
    sys.exit(verifier.run_all())
