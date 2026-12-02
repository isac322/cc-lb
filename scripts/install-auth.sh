#!/bin/sh
set -eu

DEFAULT_REPO="isac322/cc-lb"
DEFAULT_INSTALL_DIR="${HOME:-}/.local/bin"

usage() {
  cat <<'EOF'
Install cc-lb-auth from GitHub Releases with SHA-256 verification.

USAGE:
  install-auth.sh [OPTIONS]

OPTIONS:
  -v, --version <VER>       Release version without prefix (e.g. 2.2.1).
                            Defaults to the latest published cc-lb-v* release.
  -d, --install-dir <DIR>   Destination directory (default: ~/.local/bin)
  -r, --repo <OWNER/REPO>   GitHub repository (default: isac322/cc-lb)
      --base-url <URL>      Override download base URL (https:// or file://)
  -h, --help                Show this help

ENVIRONMENT:
  CC_LB_AUTH_VERSION        Default for --version
  CC_LB_AUTH_INSTALL_DIR    Default for --install-dir
  CC_LB_AUTH_REPO           Default for --repo
  CC_LB_AUTH_BASE_URL       Default for --base-url
EOF
}

err() {
  printf 'install-auth: error: %s\n' "$*" >&2
}

require_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    err "required command not found: $1"
    exit 1
  fi
}

validate_version() {
  case "$1" in
    ""|*[!0-9A-Za-z.+-]*|*/*|*..*)
      err "invalid version '$1'"
      exit 1
      ;;
  esac
  case "$1" in
    [0-9]*) ;;
    *)
      err "invalid version '$1' (expected SemVer starting with a digit)"
      exit 1
      ;;
  esac
}

validate_repo() {
  case "$1" in
    */*/*|""|/*|*/)
      err "invalid repo '$1' (expected OWNER/REPO)"
      exit 1
      ;;
    *[!0-9A-Za-z._/-]*|*..*)
      err "invalid repo '$1'"
      exit 1
      ;;
    */*) ;;
    *)
      err "invalid repo '$1' (expected OWNER/REPO)"
      exit 1
      ;;
  esac
}

fetch_to_file() {
  url="$1"
  dest="$2"
  case "$url" in
    https://*)
      if command -v curl >/dev/null 2>&1; then
        curl -fsSL --proto '=https' --tlsv1.2 --retry 3 -- "$url" > "$dest"
      elif command -v wget >/dev/null 2>&1; then
        wget -q --https-only --secure-protocol=TLSv1_2 -O "$dest" -- "$url"
      else
        err "curl or wget is required to download release artifacts"
        exit 1
      fi
      ;;
    file://*)
      local_path="${url#file://}"
      if [ ! -f "$local_path" ]; then
        err "local artifact not found: $local_path"
        exit 1
      fi
      cp -- "$local_path" "$dest"
      ;;
    *)
      err "unsupported URL scheme in '$url' (only https:// and local file:// are permitted)"
      exit 1
      ;;
  esac
}

resolve_latest_version() {
  repo="$1"
  tmp_json="$2"
  api_url="https://api.github.com/repos/${repo}/releases?per_page=30"
  fetch_to_file "$api_url" "$tmp_json"

  tag=""
  if command -v python3 >/dev/null 2>&1; then
    tag=$(python3 - "$tmp_json" <<'PY'
import json, sys
with open(sys.argv[1], "r", encoding="utf-8") as f:
    releases = json.load(f)
for rel in releases:
    if rel.get("draft") or rel.get("prerelease"):
        continue
    name = str(rel.get("tag_name") or "")
    if name.startswith("cc-lb-v"):
        print(name)
        break
PY
)
  elif command -v jq >/dev/null 2>&1; then
    tag=$(jq -r '[.[] | select(.draft == false and .prerelease == false and (.tag_name | startswith("cc-lb-v")))][0].tag_name // empty' "$tmp_json")
  else
    # POSIX fallback for minimal containers without python3 or jq.
    tag=$(tr '{' '\n' < "$tmp_json" | awk '
      /"tag_name"[[:space:]]*:[[:space:]]*"cc-lb-v/ {
        if ($0 ~ /"draft"[[:space:]]*:[[:space:]]*true/) next
        if ($0 ~ /"prerelease"[[:space:]]*:[[:space:]]*true/) next
        line = $0
        sub(/^.*"tag_name"[[:space:]]*:[[:space:]]*"/, "", line)
        sub(/".*$/, "", line)
        print line
        exit
      }
    ')
  fi

  case "$tag" in
    cc-lb-v*)
      printf '%s\n' "${tag#cc-lb-v}"
      ;;
    *)
      err "could not find a published cc-lb-v* release in ${repo}"
      exit 1
      ;;
  esac
}

detect_target() {
  os_name="${CC_LB_AUTH_TEST_UNAME_S:-$(uname -s)}"
  arch_name="${CC_LB_AUTH_TEST_UNAME_M:-$(uname -m)}"

  case "$os_name:$arch_name" in
    Darwin:arm64|Darwin:aarch64)
      printf 'aarch64-apple-darwin\n'
      ;;
    Darwin:x86_64|Darwin:amd64)
      printf 'x86_64-apple-darwin\n'
      ;;
    Linux:x86_64|Linux:amd64)
      printf 'x86_64-unknown-linux-musl\n'
      ;;
    Linux:aarch64|Linux:arm64)
      printf 'aarch64-unknown-linux-musl\n'
      ;;
    *)
      err "unsupported platform: ${os_name} (${arch_name}). Supported: macOS arm64/x86_64, Linux x86_64/aarch64."
      exit 1
      ;;
  esac
}

compute_sha256() {
  file="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$file" | awk '{print tolower($1)}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$file" | awk '{print tolower($1)}'
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 "$file" | awk '{print tolower($NF)}'
  else
    err "no SHA-256 verification tool found (need sha256sum, shasum, or openssl)"
    exit 1
  fi
}

VERSION="${CC_LB_AUTH_VERSION:-}"
INSTALL_DIR="${CC_LB_AUTH_INSTALL_DIR:-$DEFAULT_INSTALL_DIR}"
REPO="${CC_LB_AUTH_REPO:-$DEFAULT_REPO}"
BASE_URL="${CC_LB_AUTH_BASE_URL:-}"

while [ "$#" -gt 0 ]; do
  case "$1" in
    -v|--version)
      [ "$#" -ge 2 ] || { err "--version requires a value"; exit 1; }
      VERSION="$2"
      shift 2
      ;;
    -d|--install-dir)
      [ "$#" -ge 2 ] || { err "--install-dir requires a value"; exit 1; }
      INSTALL_DIR="$2"
      shift 2
      ;;
    -r|--repo)
      [ "$#" -ge 2 ] || { err "--repo requires a value"; exit 1; }
      REPO="$2"
      shift 2
      ;;
    --base-url)
      [ "$#" -ge 2 ] || { err "--base-url requires a value"; exit 1; }
      BASE_URL="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      err "unknown argument: $1"
      usage >&2
      exit 1
      ;;
  esac
done

require_cmd tar
validate_repo "$REPO"
if [ -z "$INSTALL_DIR" ]; then
  err "install directory must not be empty (set HOME or pass --install-dir)"
  exit 1
fi

TARGET="$(detect_target)"

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/cc-lb-auth-install.XXXXXX")"
TMP_DEST=""
cleanup() {
  rm -rf "$TMP_DIR"
  if [ -n "$TMP_DEST" ] && [ -e "$TMP_DEST" ]; then
    rm -f "$TMP_DEST"
  fi
}
trap cleanup EXIT INT TERM

if [ -z "$VERSION" ]; then
  VERSION="$(resolve_latest_version "$REPO" "$TMP_DIR/releases.json")"
else
  case "$VERSION" in
    cc-lb-v*) VERSION="${VERSION#cc-lb-v}" ;;
    v*) VERSION="${VERSION#v}" ;;
  esac
fi
validate_version "$VERSION"

if [ -z "$BASE_URL" ]; then
  BASE_URL="https://github.com/${REPO}/releases/download"
fi
BASE_URL="${BASE_URL%/}"

ARCHIVE="cc-lb-auth-v${VERSION}-${TARGET}.tar.gz"
SUMS_FILE="cc-lb-auth-v${VERSION}-SHA256SUMS.txt"
TAG="cc-lb-v${VERSION}"

ARCHIVE_URL="${BASE_URL}/${TAG}/${ARCHIVE}"
SUMS_URL="${BASE_URL}/${TAG}/${SUMS_FILE}"

printf 'Installing cc-lb-auth v%s (%s)...\n' "$VERSION" "$TARGET"
fetch_to_file "$ARCHIVE_URL" "$TMP_DIR/$ARCHIVE"
fetch_to_file "$SUMS_URL" "$TMP_DIR/$SUMS_FILE"

EXPECTED_SHA=$(awk -v f="$ARCHIVE" '
  {
    name = $2
    sub(/^\*/, "", name)
    if (name == f) {
      print tolower($1)
      exit
    }
  }
' "$TMP_DIR/$SUMS_FILE")

case "$EXPECTED_SHA" in
  "")
    err "checksum entry for ${ARCHIVE} not found in ${SUMS_FILE}"
    exit 1
    ;;
  *[!0-9a-f]*)
    err "malformed SHA-256 digest in ${SUMS_FILE}: ${EXPECTED_SHA}"
    exit 1
    ;;
esac
if [ "${#EXPECTED_SHA}" -ne 64 ]; then
  err "invalid SHA-256 length in ${SUMS_FILE}: ${EXPECTED_SHA}"
  exit 1
fi

ACTUAL_SHA="$(compute_sha256 "$TMP_DIR/$ARCHIVE")"
if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
  err "SHA-256 mismatch for ${ARCHIVE}: expected ${EXPECTED_SHA}, got ${ACTUAL_SHA}"
  exit 1
fi

mkdir -p "$TMP_DIR/extract" "$INSTALL_DIR"
tar -xzf "$TMP_DIR/$ARCHIVE" -C "$TMP_DIR/extract"

EXTRACTED_BIN="$TMP_DIR/extract/cc-lb-auth"
if [ ! -f "$EXTRACTED_BIN" ]; then
  err "extracted archive did not contain cc-lb-auth binary"
  exit 1
fi

DEST_BIN="${INSTALL_DIR%/}/cc-lb-auth"
if [ -d "$DEST_BIN" ]; then
  err "destination path is a directory, not a file: ${DEST_BIN}"
  exit 1
fi
TMP_DEST="$(mktemp "${INSTALL_DIR%/}/.cc-lb-auth.tmp.XXXXXX")"
cp "$EXTRACTED_BIN" "$TMP_DEST"
chmod 0755 "$TMP_DEST"
INSTALLED_VER="$("$TMP_DEST" --version)"
mv -f "$TMP_DEST" "$DEST_BIN"
TMP_DEST=""
printf 'Installed %s -> %s\n' "$INSTALLED_VER" "$DEST_BIN"

case ":${PATH:-}:" in
  *":${INSTALL_DIR%/}:"*) ;;
  *)
    printf 'Note: add %s to your PATH, e.g.:\n  export PATH="%s:$PATH"\n' "${INSTALL_DIR%/}" "${INSTALL_DIR%/}"
    ;;
esac
