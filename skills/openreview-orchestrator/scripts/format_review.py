#!/usr/bin/env python3
"""
Review comment formatter and validator for OpenReview.
Validates 3-tier severity tags and GitHub ```suggestion``` blocks.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from typing import Dict, List, Optional


SEVERITY_BADGES = {
    "BLOCKER": "🔴",
    "SUGGESTION": "🟡",
    "NIT": "💭"
}


def format_finding(
    severity: str,
    category: str,
    title: str,
    file_path: str,
    line: int,
    why: str,
    suggestion: Optional[str] = None
) -> str:
    """Format a single finding into the canonical OpenReview markdown structure."""
    sev_key = severity.upper()
    badge = SEVERITY_BADGES.get(sev_key, "🟡")
    
    lines = [
        f"{badge} **{category}: {title}**",
        f"Line {line} in `{file_path}`: {why.splitlines()[0] if why else ''}",
        "",
        f"**Why:** {why.strip()}"
    ]

    if suggestion is not None:
        clean_code = suggestion.strip("\r\n")
        lines.extend([
            "",
            "**Suggestion:**",
            "```suggestion",
            clean_code,
            "```"
        ])

    return "\n".join(lines)


_HEADER_RE = re.compile(
    r"^(?:" + "|".join(re.escape(b) for b in SEVERITY_BADGES.values()) + r") \*\*.+:\s*.+\*\*\s*$"
)
_ANCHOR_RE = re.compile(r"^Line [1-9]\d* in `[^`]+`: \S.*$")
_WHY_RE = re.compile(r"^\*\*Why:\*\* \S.*$")
_FENCE_OPEN_RE = re.compile(r"^```(\S*)\s*$")
_FENCE_CLOSE_RE = re.compile(r"^```\s*$")


def validate_review_markdown(content: str) -> List[str]:
    """Validate that review content conforms to formatting rules."""
    errors = []

    # Scan fences sequentially so a closing fence only closes the block that
    # opened it, and lines inside a block are never read as finding structure.
    structural_lines = []
    in_fence = False
    fence_is_suggestion = False
    for line in content.splitlines():
        if in_fence:
            if _FENCE_CLOSE_RE.match(line):
                in_fence = False
            continue
        open_match = _FENCE_OPEN_RE.match(line)
        if open_match:
            in_fence = True
            fence_is_suggestion = open_match.group(1) == "suggestion"
            continue
        structural_lines.append(line)
    if in_fence:
        kind = "suggestion" if fence_is_suggestion else "code"
        errors.append(f"Unclosed {kind} block: missing closing fence")

    headers = [i for i, line in enumerate(structural_lines) if _HEADER_RE.match(line)]
    if not headers:
        if any(b in line for line in structural_lines for b in SEVERITY_BADGES.values()):
            errors.append(
                "Missing valid finding header: a severity badge must start a "
                "'**Category: Title**' header followed by a line anchor and a **Why:** reason"
            )
        else:
            errors.append("Missing required severity badge (🔴, 🟡, or 💭)")
        return errors

    for pos, start in enumerate(headers):
        end = headers[pos + 1] if pos + 1 < len(headers) else len(structural_lines)
        segment = structural_lines[start + 1:end]
        anchor_idx = next((i for i, line in enumerate(segment) if _ANCHOR_RE.match(line)), None)
        why_idx = next((i for i, line in enumerate(segment) if _WHY_RE.match(line)), None)
        label = f"Finding {pos + 1}"
        if anchor_idx is None:
            errors.append(f"{label} missing line anchor (Line <n> in `<file>`: ...)")
        if why_idx is None:
            errors.append(f"{label} missing reason (**Why:** ...)")
        if anchor_idx is not None and why_idx is not None and why_idx < anchor_idx:
            errors.append(f"{label} has its **Why:** reason before its line anchor")

    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description="OpenReview comment formatter and validator")
    parser.add_argument("--validate", help="Validate a markdown file containing review comments")
    args = parser.parse_args()

    if args.validate:
        with open(args.validate, "r", encoding="utf-8") as f:
            content = f.read()
        errs = validate_review_markdown(content)
        if errs:
            for e in errs:
                print(f"[FAIL] {e}", file=sys.stderr)
            return 1
        print("[OK] Review markdown meets format standards.")
        return 0
    
    parser.print_help()
    return 0


if __name__ == "__main__":
    sys.exit(main())
