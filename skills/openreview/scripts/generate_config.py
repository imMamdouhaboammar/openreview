#!/usr/bin/env python3
"""
generate_config.py - Deterministic Configuration Generator for OpenReview

Scans repository structure to auto-detect language toolchain, recommends
appropriate sandbox and LLM defaults, and emits valid openreview.config.json.
"""

import sys
import os
import json

def detect_ecosystem(base_dir="."):
    if os.path.exists(os.path.join(base_dir, "Cargo.toml")):
        return "rust"
    if os.path.exists(os.path.join(base_dir, "go.mod")):
        return "go"
    if os.path.exists(os.path.join(base_dir, "pyproject.toml")) or os.path.exists(os.path.join(base_dir, "requirements.txt")):
        return "python"
    if os.path.exists(os.path.join(base_dir, "package.json")):
        return "node"
    return "generic"

def generate_config(base_dir=".", provider="anthropic", sandbox="docker", output_path=None):
    ecosystem = detect_ecosystem(base_dir)

    # Only fields the native runtime actually loads (Config::from_env_with_file).
    # Anything else is rejected at startup instead of silently ignored, and
    # credentials are environment-only, so they are never emitted here.
    config = {
        "version": "1.0.0",
        "bot_username": "openreview",
        "server": {
            "host": "0.0.0.0",
            "port": 3000
        },
        "sandbox": {
            "driver": sandbox
        },
        "llm": {
            "provider": provider,
            "model": "claude-3-7-sonnet-20250219" if provider == "anthropic" else ("gpt-4o" if provider == "openai" else ("gemini-2.5-flash" if provider == "gemini" else "deepseek-r1:latest"))
        }
    }

    target = output_path or os.path.join(base_dir, "openreview.config.json")
    with open(target, "w", encoding="utf-8") as f:
        json.dump(config, f, indent=2)

    print(f"Generated {target} (Ecosystem: {ecosystem}, Provider: {provider}, Sandbox: {sandbox})")
    return target

if __name__ == "__main__":
    out = sys.argv[1] if len(sys.argv) > 1 else "openreview.config.json"
    generate_config(output_path=out)
