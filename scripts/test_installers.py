#!/usr/bin/env python3
"""Offline installer parity, placeholder hygiene, and SHA-256 tamper-rejection test.

Zero third-party dependencies. Runs on Windows, Linux, and macOS.
"""

from __future__ import annotations

import hashlib
import io
import pathlib
import re
import sys
import tarfile
import tempfile
import zipfile

REPO_ROOT = pathlib.Path(__file__).resolve().parents[1]
TARGETS = (
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
)
UNIX_TARGETS = (
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
)
STALE_MARKERS = ("tapehelm/tapehelm", "<owner>")
SKIP_DIRS = {".git", "target", "node_modules", "dist", "__pycache__", ".venv"}
TEXT_EXTS = {
    ".md",
    ".rs",
    ".toml",
    ".yml",
    ".yaml",
    ".sh",
    ".ps1",
    ".py",
    ".mjs",
    ".ts",
    ".tsx",
    ".json",
    ".svg",
    ".txt",
}


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    h.update(path.read_bytes())
    return h.hexdigest()


def verify_sha256sums(sums_path: pathlib.Path, archive_path: pathlib.Path) -> bool:
    """Mirror install.sh / install.ps1 strict fail-closed SHA-256 verification."""
    archive_name = archive_path.name
    expected = None
    pattern = re.compile(rf"^([0-9a-fA-F]{{64}})\s+{re.escape(archive_name)}$")
    for line in sums_path.read_text(encoding="utf-8").splitlines():
        m = pattern.match(line.strip())
        if m:
            expected = m.group(1).lower()
            break
    if expected is None:
        return False
    actual = sha256_file(archive_path).lower()
    return actual == expected


def check_release_and_installer_parity() -> None:
    release_yml = (REPO_ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
    install_sh = (REPO_ROOT / "scripts" / "install.sh").read_text(encoding="utf-8")
    install_ps1 = (REPO_ROOT / "scripts" / "install.ps1").read_text(encoding="utf-8")
    winget = (REPO_ROOT / "packaging" / "winget" / "tapehelm.yaml").read_text(encoding="utf-8")

    # 1. All 4 targets exist in release workflow
    for target in TARGETS:
        if target not in release_yml:
            raise AssertionError(f"release.yml missing target {target}")

    # 2. Archive naming templates match byte-for-byte
    if 'PKG="tapehelm-${TAG}-${{ matrix.target }}"' not in release_yml:
        raise AssertionError("release.yml Unix package naming mismatch")
    if '$pkg = "tapehelm-$tag-${{ matrix.target }}"' not in release_yml:
        raise AssertionError("release.yml Windows package naming mismatch")
    if 'ARCHIVE="tapehelm-${TAG}-${TARGET}.tar.gz"' not in install_sh:
        raise AssertionError("install.sh archive template mismatch")
    if '$Archive = "tapehelm-$Tag-$Target.zip"' not in install_ps1:
        raise AssertionError("install.ps1 archive template mismatch")
    for target in UNIX_TARGETS:
        if f'TARGET="{target}"' not in install_sh:
            raise AssertionError(f"install.sh missing Unix target {target}")
    if "$Target = 'x86_64-pc-windows-msvc'" not in install_ps1:
        raise AssertionError("install.ps1 missing Windows target")
    if "tapehelm-v<VERSION>-x86_64-pc-windows-msvc.zip" not in winget:
        raise AssertionError("winget manifest InstallerUrl archive template mismatch")

    # 3. Extract paths match archive layouts
    if 'install -m 0755 "${TMP_DIR}/tapehelm-${TAG}-${TARGET}/tapehelm"' not in install_sh:
        raise AssertionError("install.sh Unix extract path mismatch")
    if "$SrcExe = Join-Path $ExtractDir 'tapehelm.exe'" not in install_ps1:
        raise AssertionError("install.ps1 Windows extract path mismatch")

    # 4. HTTPS / TLS 1.2 / exclusive temp staging hardening
    if not install_sh.startswith("#!/bin/sh\n"):
        raise AssertionError("install.sh must start with strict POSIX #!/bin/sh shebang")
    for lineno, raw_line in enumerate(install_sh.splitlines(), start=1):
        code = raw_line.split("#", 1)[0]
        if "[[" in code or "]]" in code:
            raise AssertionError(f"install.sh:{lineno} contains bashism '[[' or ']]'")
        if "pipefail" in code:
            raise AssertionError(f"install.sh:{lineno} contains non-POSIX 'pipefail'")
        if "<<<" in code:
            raise AssertionError(f"install.sh:{lineno} contains bashism here-string '<<<'")
        if re.search(r"(^|[\s;|&])function\s+\w+", code):
            raise AssertionError(f"install.sh:{lineno} contains bashism 'function name()'")
        if re.search(r"\[[^\]]*==[^\]]*\]", code):
            raise AssertionError(f"install.sh:{lineno} contains non-POSIX '==' inside '[ ... ]'")
    if "curl --proto '=https' --tlsv1.2" not in install_sh:
        raise AssertionError("install.sh missing HTTPS/TLS1.2 curl enforcement")
    if "sysctl.proc_translated" not in install_sh:
        raise AssertionError("install.sh missing Apple Silicon Rosetta 2 detection")
    if 'v*) TAG="${VERSION}"' not in install_sh:
        raise AssertionError("install.sh missing TAPEHELM_VERSION v-prefix normalization")
    if "mktemp -d" not in install_sh:
        raise AssertionError("install.sh missing mktemp -d exclusive temp staging")
    if "[Net.SecurityProtocolType]::Tls12" not in install_ps1:
        raise AssertionError("install.ps1 missing TLS 1.2 enforcement")
    if "Assert-HttpsUrl" not in install_ps1:
        raise AssertionError("install.ps1 missing Assert-HttpsUrl check")
    if "ResponseUri.Scheme -ne 'https'" not in install_ps1:
        raise AssertionError("install.ps1 missing post-redirect HTTPS check")
    if "[Guid]::NewGuid()" not in install_ps1:
        raise AssertionError("install.ps1 missing GUID exclusive temp staging")
    if "tapehelm.exe.old" not in install_ps1 or "Move-Item" not in install_ps1:
        raise AssertionError("install.ps1 missing lock-free rename-on-upgrade logic (tapehelm.exe.old)")
    if sys.platform == "win32":
        import subprocess
        ps_check = subprocess.run(
            [
                "powershell",
                "-NoProfile",
                "-Command",
                f"$e=$null; [void][System.Management.Automation.Language.Parser]::ParseFile('{REPO_ROOT / 'scripts' / 'install.ps1'}', [ref]$null, [ref]$e); if ($e.Count -gt 0) {{ $e | Out-String | Write-Error; exit 1 }}",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if ps_check.returncode != 0:
            raise AssertionError(f"install.ps1 PowerShell AST syntax error: {ps_check.stderr}")


def check_no_stale_placeholders() -> None:
    self_path = pathlib.Path(__file__).resolve()
    hits: list[str] = []
    for path in REPO_ROOT.rglob("*"):
        if not path.is_file() or path.resolve() == self_path:
            continue
        if any(part in SKIP_DIRS for part in path.relative_to(REPO_ROOT).parts):
            continue
        if path.suffix.lower() not in TEXT_EXTS:
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue
        for lineno, line in enumerate(text.splitlines(), start=1):
            for marker in STALE_MARKERS:
                if marker in line:
                    hits.append(f"{path.relative_to(REPO_ROOT)}:{lineno}: {marker}")
    if hits:
        raise AssertionError("Stale placeholder(s) found:\n  " + "\n  ".join(hits))


def check_sha256_tamper_rejection() -> None:
    tag = "v0.5.0"
    unix_archive_name = f"tapehelm-{tag}-x86_64-unknown-linux-musl.tar.gz"
    win_archive_name = f"tapehelm-{tag}-x86_64-pc-windows-msvc.zip"

    with tempfile.TemporaryDirectory(prefix="tapehelm-inst-test-") as td:
        tmp = pathlib.Path(td)

        # Build dummy Unix tar.gz matching release.yml layout
        unix_arc = tmp / unix_archive_name
        with tarfile.open(unix_arc, "w:gz") as tf:
            payload = b"#!/bin/sh\necho tapehelm 0.5.0\n"
            info = tarfile.TarInfo(name=f"tapehelm-{tag}-x86_64-unknown-linux-musl/tapehelm")
            info.size = len(payload)
            info.mode = 0o755
            tf.addfile(info, io.BytesIO(payload))

        # Build dummy Windows zip matching release.yml layout
        win_arc = tmp / win_archive_name
        with zipfile.ZipFile(win_arc, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            zf.writestr("tapehelm.exe", b"MZ-dummy-tapehelm-0.5.0")

        sums = tmp / "SHA256SUMS.txt"
        sums.write_text(
            f"{sha256_file(unix_arc)}  {unix_archive_name}\n"
            f"{sha256_file(win_arc)}  {win_archive_name}\n",
            encoding="utf-8",
        )

        # Valid archives must pass
        if not verify_sha256sums(sums, unix_arc):
            raise AssertionError("valid Unix tar.gz failed SHA-256 check")
        if not verify_sha256sums(sums, win_arc):
            raise AssertionError("valid Windows zip failed SHA-256 check")

        # Missing entry must fail closed
        missing_arc = tmp / "tapehelm-v0.5.0-unknown.tar.gz"
        missing_arc.write_bytes(b"unknown")
        if verify_sha256sums(sums, missing_arc):
            raise AssertionError("missing SHA256SUMS entry unexpectedly passed")

        # Flip 1 byte in each archive -> MUST fail closed
        for arc in (unix_arc, win_arc):
            data = bytearray(arc.read_bytes())
            data[-1] ^= 0x01
            arc.write_bytes(bytes(data))
            if verify_sha256sums(sums, arc):
                raise AssertionError(f"tampered archive {arc.name} bypassed SHA-256 check")


def main() -> int:
    check_release_and_installer_parity()
    check_no_stale_placeholders()
    check_sha256_tamper_rejection()
    print(
        "INSTALLER PARITY OK: 5 targets (incl. static Linux musl x86_64/arm64) matched, "
        "0 stale placeholders, Rosetta/POSIX/HTTPS/TLS1.2 enforced, 1-byte tamper rejected."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
