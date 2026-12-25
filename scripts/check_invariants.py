#!/usr/bin/env python3
"""Static invariant verifier for Tapehelm.

Enforces:
  1. Zero `f32`/`f64` occurrences across all crate source files except
     `crates/th-store/src/greeks.rs`.
  2. Zero Rust `unsafe` keyword occurrences across all crate source files and
     examples except the CSP `'unsafe-inline'` header string in
     `crates/th-server/src/security.rs`.
"""

from __future__ import annotations

from pathlib import Path
import re
import sys

FLOAT_PATTERN: re.Pattern[str] = re.compile(r"\b(f32|f64)\b")
UNSAFE_PATTERN: re.Pattern[str] = re.compile(r"\bunsafe\b")
ALLOWED_FLOAT_FILE: Path = Path("crates/th-store/src/greeks.rs")
ALLOWED_UNSAFE_CSP_FILE: Path = Path("crates/th-server/src/security.rs")


def scan_files(repo_root: Path) -> tuple[list[str], list[str]]:
    """Scan all Rust source/example files and return (float_violations, unsafe_violations)."""
    crates_dir = repo_root / "crates"
    if not crates_dir.is_dir():
        raise FileNotFoundError(f"Missing crates directory: {crates_dir}")

    float_violations: list[str] = []
    unsafe_violations: list[str] = []

    rs_files = sorted(crates_dir.glob("*/src/**/*.rs")) + sorted(
        crates_dir.glob("*/examples/**/*.rs")
    )
    for file_path in rs_files:
        rel_path = file_path.relative_to(repo_root)
        try:
            text = file_path.read_text(encoding="utf-8")
        except OSError as exc:
            raise OSError(f"Failed to read {rel_path}: {exc}") from exc

        for line_no, line in enumerate(text.splitlines(), start=1):
            if rel_path != ALLOWED_FLOAT_FILE and FLOAT_PATTERN.search(line):
                float_violations.append(f"{rel_path}:{line_no}: {line.strip()}")

            if UNSAFE_PATTERN.search(line):
                if rel_path == ALLOWED_UNSAFE_CSP_FILE and "unsafe-inline" in line:
                    continue
                unsafe_violations.append(f"{rel_path}:{line_no}: {line.strip()}")

    return float_violations, unsafe_violations


def main() -> int:
    """Run invariant checks from repository root and return process exit code."""
    repo_root = Path(__file__).resolve().parent.parent
    try:
        float_violations, unsafe_violations = scan_files(repo_root)
    except (FileNotFoundError, OSError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    if float_violations:
        print("FAIL: disallowed floating-point usage found:", file=sys.stderr)
        for item in float_violations:
            print(f"  {item}", file=sys.stderr)

    if unsafe_violations:
        print("FAIL: disallowed unsafe usage found:", file=sys.stderr)
        for item in unsafe_violations:
            print(f"  {item}", file=sys.stderr)

    if float_violations or unsafe_violations:
        return 1

    print("PASS: 0 disallowed float hits, 0 Rust unsafe hits.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
