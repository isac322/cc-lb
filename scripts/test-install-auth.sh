#!/usr/bin/env bash
set -euo pipefail

# Offline and built-archive verification for scripts/install-auth.sh.

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "$script_dir/.." && pwd)"
installer="$repo_root/scripts/install-auth.sh"

archive_dir=""
archive_version=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --archive-dir)
      archive_dir="${2:?--archive-dir requires a path}"
      shift 2
      ;;
    --version)
      archive_version="${2:?--version requires a version}"
      shift 2
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

detect_host_target() {
  case "$(uname -s):$(uname -m)" in
    Darwin:arm64|Darwin:aarch64) echo "aarch64-apple-darwin" ;;
    Darwin:x86_64|Darwin:amd64) echo "x86_64-apple-darwin" ;;
    Linux:x86_64|Linux:amd64) echo "x86_64-unknown-linux-musl" ;;
    Linux:aarch64|Linux:arm64) echo "aarch64-unknown-linux-musl" ;;
    *)
      echo "Unsupported test host $(uname -s):$(uname -m)" >&2
      exit 1
      ;;
  esac
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print tolower($1)}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print tolower($1)}'
  else
    echo "Neither sha256sum nor shasum found" >&2
    exit 1
  fi
}

tmp_root="$(mktemp -d "${TMPDIR:-/tmp}/test-install-auth.XXXXXX")"
cleanup() {
  rm -rf "$tmp_root"
}
trap cleanup EXIT

target="$(detect_host_target)"

if [ -n "$archive_dir" ]; then
  if [ -z "$archive_version" ]; then
    echo "--version is required when --archive-dir is set" >&2
    exit 2
  fi
  base_dir="$tmp_root/mirror"
  mkdir -p "$base_dir"
  ln -s "$(cd "$archive_dir" && pwd)" "$base_dir/cc-lb-v${archive_version}"

  install_dir="$tmp_root/bin-real"
  sh "$installer" \
    --version "$archive_version" \
    --install-dir "$install_dir" \
    --base-url "file://${base_dir}"

  test -x "$install_dir/cc-lb-auth"
  ver_out="$("$install_dir/cc-lb-auth" --version)"
  if [[ "$ver_out" != *"$archive_version"* ]]; then
    echo "Expected version '$archive_version' from installed binary, got: $ver_out" >&2
    exit 1
  fi
  "$install_dir/cc-lb-auth" --help >/dev/null
  echo "PASS: built-archive install verification ($target v${archive_version})"
  exit 0
fi

# Mode 1: Offline synthetic fixture tests (happy path + fail-closed tampering checks).
version="9.9.9-test"
tag="cc-lb-v${version}"
archive="cc-lb-auth-v${version}-${target}.tar.gz"
sums="cc-lb-auth-v${version}-SHA256SUMS.txt"

stage="$tmp_root/stage"
mirror="$tmp_root/mirror"
mkdir -p "$stage" "$mirror/$tag"

cat > "$stage/cc-lb-auth" <<'EOF'
#!/bin/sh
if [ "${1:-}" = "--version" ]; then
  echo "cc-lb-auth 9.9.9-test"
  exit 0
fi
exit 0
EOF
chmod 0755 "$stage/cc-lb-auth"
cp "$repo_root/LICENSE" "$stage/LICENSE"

tar -czf "$mirror/$tag/$archive" -C "$stage" cc-lb-auth LICENSE
valid_sha="$(sha256_of "$mirror/$tag/$archive")"
printf '%s  %s\n' "$valid_sha" "$archive" > "$mirror/$tag/$sums"

# 1. Valid installation + overwrite idempotency
install_ok="$tmp_root/bin-ok"
sh "$installer" --version "v${version}" --install-dir "$install_ok" --base-url "file://${mirror}"
test -x "$install_ok/cc-lb-auth"
test "$("$install_ok/cc-lb-auth" --version)" = "cc-lb-auth 9.9.9-test"

# 2. Tampered archive must fail closed and leave destination absent
mirror_bad="$tmp_root/mirror-bad"
mkdir -p "$mirror_bad/$tag"
printf 'corrupted-bytes' > "$mirror_bad/$tag/$archive"
printf '%s  %s\n' "$valid_sha" "$archive" > "$mirror_bad/$tag/$sums"
install_bad="$tmp_root/bin-bad"
if sh "$installer" --version "$version" --install-dir "$install_bad" --base-url "file://${mirror_bad}" >/dev/null 2>&1; then
  echo "FAIL: installer accepted corrupted archive" >&2
  exit 1
fi
if [ -e "$install_bad/cc-lb-auth" ]; then
  echo "FAIL: corrupted archive left installed binary" >&2
  exit 1
fi

# 3. Missing checksum entry must fail closed
mirror_missing="$tmp_root/mirror-missing"
mkdir -p "$mirror_missing/$tag"
cp "$mirror/$tag/$archive" "$mirror_missing/$tag/$archive"
printf '%s  other-target.tar.gz\n' "$valid_sha" > "$mirror_missing/$tag/$sums"
install_missing="$tmp_root/bin-missing"
if sh "$installer" --version "$version" --install-dir "$install_missing" --base-url "file://${mirror_missing}" >/dev/null 2>&1; then
  echo "FAIL: installer accepted missing SHA256SUMS entry" >&2
  exit 1
fi

# 4. Unsupported OS/arch must fail closed
if CC_LB_AUTH_TEST_UNAME_S="FreeBSD" CC_LB_AUTH_TEST_UNAME_M="sparc64" \
  sh "$installer" --version "$version" --install-dir "$tmp_root/bin-os" --base-url "file://${mirror}" >/dev/null 2>&1; then
  echo "FAIL: installer accepted unsupported OS/arch" >&2
  exit 1
fi

# 5. Staged smoke-check failure must preserve pre-existing binary and clean up staging temp file
stage_fail="$tmp_root/stage-fail"
mirror_fail="$tmp_root/mirror-fail"
mkdir -p "$stage_fail" "$mirror_fail/$tag"
cat > "$stage_fail/cc-lb-auth" <<'EOF'
#!/bin/sh
exit 42
EOF
chmod 0755 "$stage_fail/cc-lb-auth"
cp "$repo_root/LICENSE" "$stage_fail/LICENSE"
tar -czf "$mirror_fail/$tag/$archive" -C "$stage_fail" cc-lb-auth LICENSE
fail_sha="$(sha256_of "$mirror_fail/$tag/$archive")"
printf '%s  %s\n' "$fail_sha" "$archive" > "$mirror_fail/$tag/$sums"

if sh "$installer" --version "$version" --install-dir "$install_ok" --base-url "file://${mirror_fail}" >/dev/null 2>&1; then
  echo "FAIL: installer accepted replacement failing --version smoke check" >&2
  exit 1
fi
if [ "$("$install_ok/cc-lb-auth" --version)" != "cc-lb-auth 9.9.9-test" ]; then
  echo "FAIL: failed replacement overwrote existing working binary" >&2
  exit 1
fi
if find "$install_ok" -name '.cc-lb-auth.tmp.*' | grep -q .; then
  echo "FAIL: failed replacement left staging file behind" >&2
  exit 1
fi

# 6. Directory collision at final destination path must fail cleanly without moving temp binary inside
dir_collision="$tmp_root/bin-dir-collision"
mkdir -p "$dir_collision/cc-lb-auth"
if sh "$installer" --version "$version" --install-dir "$dir_collision" --base-url "file://${mirror}" >/dev/null 2>&1; then
  echo "FAIL: installer succeeded when destination path is a directory" >&2
  exit 1
fi
if [ -n "$(ls -A "$dir_collision/cc-lb-auth")" ]; then
  echo "FAIL: installer wrote files inside destination directory on collision" >&2
  exit 1
fi
if find "$dir_collision" -maxdepth 1 -name '.cc-lb-auth.tmp.*' | grep -q .; then
  echo "FAIL: directory collision left staging file behind" >&2
  exit 1
fi

echo "PASS: offline install-auth.sh tests (valid, tamper, missing-checksum, unsupported-os, preserve-on-smoke-fail, dir-collision)"
