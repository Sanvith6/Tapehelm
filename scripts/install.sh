#!/bin/sh
set -eu

REPO="${TAPEHELM_REPO:-Sanvith6/Tapehelm}"
VERSION="${TAPEHELM_VERSION:-latest}"
INSTALL_DIR="${TAPEHELM_INSTALL_DIR:-$HOME/.local/bin}"

OS="$(uname -s)"
ARCH="$(uname -m)"

# Detect Apple Silicon running under Rosetta 2 so M-series Macs install native arm64.
if [ "${OS}" = "Darwin" ] && [ "${ARCH}" = "x86_64" ]; then
  if [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || printf '0')" = "1" ]; then
    ARCH="arm64"
  fi
fi

case "${OS}:${ARCH}" in
  Linux:x86_64)   TARGET="x86_64-unknown-linux-musl" ;;
  Linux:aarch64|Linux:arm64) TARGET="aarch64-unknown-linux-musl" ;;
  Darwin:arm64)   TARGET="aarch64-apple-darwin" ;;
  Darwin:x86_64)  TARGET="x86_64-apple-darwin" ;;
  *)
    echo "error: unsupported platform ${OS}/${ARCH}" >&2
    exit 1
    ;;
esac

if [ "${VERSION}" = "latest" ]; then
  RELEASE_JSON="$(curl --proto '=https' --tlsv1.2 -fsSL "https://api.github.com/repos/${REPO}/releases/latest")" || {
    echo "error: failed to fetch latest release metadata for ${REPO}" >&2
    exit 1
  }
  TAG="$(printf '%s\n' "${RELEASE_JSON}" | sed -n 's/.*"tag_name" *: *"\([^"]*\)".*/\1/p' | head -n 1)"
else
  case "${VERSION}" in
    v*) TAG="${VERSION}" ;;
    *)  TAG="v${VERSION}" ;;
  esac
fi

if [ -z "${TAG}" ] || [ "${TAG}" = "latest" ]; then
  echo "error: failed to resolve release tag for ${REPO} (got '${TAG}')" >&2
  exit 1
fi

ARCHIVE="tapehelm-${TAG}-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT

echo "Downloading ${ARCHIVE} from ${REPO}..."
curl --proto '=https' --tlsv1.2 -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMP_DIR}/${ARCHIVE}"
curl --proto '=https' --tlsv1.2 -fsSL "${BASE_URL}/SHA256SUMS.txt" -o "${TMP_DIR}/SHA256SUMS.txt"

EXPECTED_SHA="$(grep " ${ARCHIVE}\$" "${TMP_DIR}/SHA256SUMS.txt" | awk '{print $1}' | head -n 1)"
if [ -z "${EXPECTED_SHA}" ]; then
  echo "error: checksum entry not found for ${ARCHIVE}" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL_SHA="$(sha256sum "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  ACTUAL_SHA="$(shasum -a 256 "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
else
  echo "error: neither sha256sum nor shasum found" >&2
  exit 1
fi

if [ "${ACTUAL_SHA}" != "${EXPECTED_SHA}" ]; then
  echo "error: SHA256 mismatch! expected=${EXPECTED_SHA} actual=${ACTUAL_SHA}" >&2
  exit 1
fi

mkdir -p "${INSTALL_DIR}"
tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "${TMP_DIR}"
install -m 0755 "${TMP_DIR}/tapehelm-${TAG}-${TARGET}/tapehelm" "${INSTALL_DIR}/tapehelm"

echo "Installed ${INSTALL_DIR}/tapehelm"
case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    echo "Add ${INSTALL_DIR} to your PATH (for Ubuntu/Debian login shells, add to ~/.profile and ~/.bashrc):"
    echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
    ;;
esac
"${INSTALL_DIR}/tapehelm" --help | head -n 1 || true
