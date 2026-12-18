#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
ROOT_DIR=$(CDPATH= cd -- "$SCRIPT_DIR/../.." && pwd)
TARGET_DIR="$ROOT_DIR/target/test-bins"
mkdir -p "$TARGET_DIR"

# A non-auto preference is also part of the cached install identity. If the
# existing binary was installed by another package manager, rebuild its
# generated target/test-bins directory before reusing it.

installed_packages_match() {
  local client_dir=$1
  shift
  python3 - "$client_dir" "$@" <<'PY'
import json
import sys
from pathlib import Path

client_dir = Path(sys.argv[1])
for spec in sys.argv[2:]:
    name, expected = spec.rsplit("@", 1)
    package_json = client_dir / "node_modules" / name / "package.json"
    try:
        actual = json.loads(package_json.read_text())["version"]
    except (FileNotFoundError, KeyError, json.JSONDecodeError):
        sys.exit(1)
    if actual != expected:
        sys.exit(1)
PY
}

install_client() {
  local client=$1
  local package=$2
  local version=$3
  local binary=$4
  local env_name=$5
  local installer_preference=${6:-auto}
  local package_specs=("$package@$version")
  if [ "$#" -gt 6 ]; then
    package_specs+=("${@:7}")
  fi
  local client_dir="$TARGET_DIR/$client"
  local status_file="$client_dir/install-status"
  local bin_path="$client_dir/node_modules/.bin/$binary"
  mkdir -p "$client_dir"

  if [ "${REAL_CLIENT_SKIP_INSTALL:-0}" = "1" ]; then
    if [ -x "$bin_path" ]; then
      printf -v "$env_name" '%s' "$bin_path"
      export "$env_name"
      return 0
    fi
    printf 'FAIL reason: %s: binary missing at %s while REAL_CLIENT_SKIP_INSTALL=1\n' \
      "$client" "$bin_path" >&2
    return 1
  fi

  if [ -x "$bin_path" ] &&
    installed_packages_match "$client_dir" "${package_specs[@]}" && {
    [ "$installer_preference" = "auto" ] ||
      grep -q "installer=$installer_preference" "$status_file" 2>/dev/null
  }; then
    if [ ! -f "$status_file" ]; then
      if [ "$installer_preference" = "auto" ]; then
        printf 'PASS %s %s@%s binary=%s\n' "$client" "$package" "$version" "$bin_path" > "$status_file"
      else
        printf 'PASS %s %s@%s binary=%s installer=%s\n' \
          "$client" "$package" "$version" "$bin_path" "$installer_preference" > "$status_file"
      fi
    fi
    printf -v "$env_name" '%s' "$bin_path"
    export "$env_name"
    return 0
  fi

  if [ "$installer_preference" != "auto" ]; then
    rm -rf "$client_dir"
    mkdir -p "$client_dir"
  fi

  printf 'installing %s from %s@%s into %s\n' "$client" "$package" "$version" "$client_dir"
  local installer
  local rc
  if [ "$installer_preference" = "npm" ]; then
    if ! command -v npm >/dev/null 2>&1 || ! npm --version >/dev/null 2>&1; then
      printf 'FAIL reason: %s: npm is required to install %s@%s reproducibly\n' \
        "$client" "$package" "$version" > "$status_file"
      printf 'FAIL reason: %s: npm is required to install %s@%s reproducibly\n' \
        "$client" "$package" "$version" >&2
      return 1
    fi
    installer=npm
    if (cd "$client_dir" && npm install "${package_specs[@]}"); then
      rc=0
    else
      rc=$?
    fi
  elif command -v bun >/dev/null 2>&1 && bun --version >/dev/null 2>&1; then
    installer=bun
    if (cd "$client_dir" && bun add "${package_specs[@]}"); then
      rc=0
    else
      rc=$?
    fi
  elif command -v npm >/dev/null 2>&1 && npm --version >/dev/null 2>&1; then
    installer=npm
    if (cd "$client_dir" && npm install "${package_specs[@]}"); then
      rc=0
    else
      rc=$?
    fi
  else
    printf 'FAIL reason: %s: neither bun nor npm is available to install %s@%s\n' \
      "$client" "$package" "$version" > "$status_file"
    printf 'FAIL reason: %s: neither bun nor npm is available to install %s@%s\n' \
      "$client" "$package" "$version" >&2
    return 1
  fi
  if [ "$rc" -eq 0 ]; then
    if [ -x "$bin_path" ] &&
      installed_packages_match "$client_dir" "${package_specs[@]}"; then
      printf 'PASS %s %s@%s binary=%s installer=%s\n' "$client" "$package" "$version" "$bin_path" "$installer" > "$status_file"
      printf -v "$env_name" '%s' "$bin_path"
      export "$env_name"
      return 0
    fi
    printf 'FAIL reason: %s: %s install did not resolve the pinned package set\n' \
      "$client" "$installer" > "$status_file"
    printf 'FAIL reason: %s: %s install did not resolve the pinned package set\n' \
      "$client" "$installer" >&2
    return 1
  fi

  printf 'FAIL reason: %s: %s install failed for %s@%s\n' \
    "$client" "$installer" "$package" "$version" > "$status_file"
  printf 'FAIL reason: %s: %s install failed for %s@%s\n' \
    "$client" "$installer" "$package" "$version" >&2
  return 1
}
install_requested() {
  local client=$1
  shift
  if [ -n "${REAL_CLIENT_ONLY:-}" ] && [ "$REAL_CLIENT_ONLY" != "$client" ]; then
    return 0
  fi
  install_client "$client" "$@"
}

verify_senpi_markers() {
  local client_dir="$TARGET_DIR/senpi"
  python3 - "$client_dir" <<'PY'
import sys
import re
from pathlib import Path

root = Path(sys.argv[1]) / "node_modules" / "@code-yeongyu" / "senpi"
# Senpi ships either per-module files under dist/core or esbuild bundles under
# dist/bundle (minified spacing), so scan every shipped JS file.
sources = {
    path.relative_to(root).as_posix(): path.read_text()
    for path in sorted((root / "dist").rglob("*.js"))
}
allowed_main_prefixes = (
    "You are ${context.appName ?? APP_NAME},",
    "You are ${context.appName ?? APP_NAME} on ",
    "You are ${appName},",
)
builder_pattern = re.compile(r"function (build[A-Za-z0-9]+Core)\(")
core_builders = []
for name, text in sources.items():
    builders = list(builder_pattern.finditer(text))
    for index, builder in enumerate(builders):
        end = builders[index + 1].start() if index + 1 < len(builders) else len(text)
        body = text[builder.end():end]
        return_prompt = re.search(r"\breturn\s*(?:\[\s*)?`([^`]*)", body, re.DOTALL)
        if return_prompt is None:
            print(
                f"FAIL reason: senpi core prompt builder shape drifted in {name}: {builder.group(1)}",
                file=sys.stderr,
            )
            sys.exit(1)
        prompt = re.sub(r"\s*\?\?\s*", " ?? ", return_prompt.group(1).lstrip())
        if not prompt.startswith(allowed_main_prefixes):
            print(
                f"FAIL reason: senpi main prompt prefix drifted in {name}: {prompt[:80]!r}",
                file=sys.stderr,
            )
            sys.exit(1)
        core_builders.append(f"{name}:{builder.group(1)}")
if not core_builders:
    print("FAIL reason: no senpi core prompt builders found", file=sys.stderr)
    sys.exit(1)

example = root / "examples" / "extensions" / "subagent" / "index.ts"
try:
    example_text = example.read_text()
except OSError as error:
    print(f"FAIL reason: senpi marker source unavailable: {example}: {error}", file=sys.stderr)
    sys.exit(1)
if "args.push(`Task: ${task}`);" not in example_text:
    print("FAIL reason: senpi subagent example no longer prefixes the delegated prompt with 'Task: '", file=sys.stderr)
    sys.exit(1)

markers = [
    "You are ${appName}, a coding agent",
    "Generate a concise title for this coding-agent session.",
    "You are a context summarization assistant.",
    "You analyze attached media for a downstream agent that cannot inspect the attachments directly.",
    ":btw:",
    "The user is asking a side question about the conversation so far, outside the main task.",
    "Answer it directly and concisely from the context above.",
    "Do not continue any task, do not modify anything, and do not treat this as new work.",
]
for marker in markers:
    if not any(marker in text for text in sources.values()):
        print(f"FAIL reason: senpi request marker drifted: {marker!r}", file=sys.stderr)
        sys.exit(1)

print("PASS senpi request-family markers match pinned package")
PY
}

if [ -z "${REAL_CLIENT_ONLY:-}" ] && [ "${REAL_CLIENT_SKIP_INSTALL:-0}" != "1" ]; then
  install_client claude-code @anthropic-ai/claude-code 2.1.345 claude CLAUDE_CODE_BIN &
  pid_claude=$!
  install_client opencode opencode-ai 1.19.6 opencode OPENCODE_BIN &
  pid_opencode=$!
  # Pin the published 1.10.0 package set explicitly so the tested pi binary and
  # its companion packages stay in lockstep.
  install_client pi @earendil-works/pi-coding-agent 1.10.0 pi PI_BIN npm \
    @earendil-works/pi-ai@1.10.0 \
    @earendil-works/pi-agent-core@1.10.0 \
    @earendil-works/pi-tui@1.10.0 &
  pid_pi=$!
  install_client senpi @code-yeongyu/senpi 2026.12.18-9 senpi SENPI_BIN &
  pid_senpi=$!

  install_failed=0
  for pid in "$pid_claude" "$pid_opencode" "$pid_pi" "$pid_senpi"; do
    wait "$pid" || install_failed=1
  done
  [ "$install_failed" -eq 0 ] || exit 1

  export CLAUDE_CODE_BIN="$TARGET_DIR/claude-code/node_modules/.bin/claude"
  export OPENCODE_BIN="$TARGET_DIR/opencode/node_modules/.bin/opencode"
  export PI_BIN="$TARGET_DIR/pi/node_modules/.bin/pi"
  export SENPI_BIN="$TARGET_DIR/senpi/node_modules/.bin/senpi"

  # opencode-ai installs both AVX2 and baseline/musl optional packages on Linux x64 (~177 MB dead weight).
  if [ "$(uname -s)" = "Linux" ] && grep -qw avx2 /proc/cpuinfo 2>/dev/null; then
    for unused_opencode_dir in \
      "$TARGET_DIR/opencode/node_modules/opencode-linux-x64-baseline" \
      "$TARGET_DIR/opencode/node_modules/opencode-linux-x64-musl" \
      "$TARGET_DIR/opencode/node_modules/opencode-linux-x64-baseline-musl"; do
      if [ -d "$unused_opencode_dir" ]; then
        rm -rf "$unused_opencode_dir"
      fi
    done
    "$OPENCODE_BIN" --version >/dev/null
  fi
else
  install_requested claude-code @anthropic-ai/claude-code 2.1.345 claude CLAUDE_CODE_BIN
  install_requested opencode opencode-ai 1.19.6 opencode OPENCODE_BIN
  # Pin the published 1.10.0 package set explicitly so the tested pi binary and
  # its companion packages stay in lockstep.
  install_requested pi @earendil-works/pi-coding-agent 1.10.0 pi PI_BIN npm \
    @earendil-works/pi-ai@1.10.0 \
    @earendil-works/pi-agent-core@1.10.0 \
    @earendil-works/pi-tui@1.10.0
  install_requested senpi @code-yeongyu/senpi 2026.12.18-9 senpi SENPI_BIN
fi
if { [ -z "${REAL_CLIENT_ONLY:-}" ] || [ "$REAL_CLIENT_ONLY" = "senpi" ]; } && [ "${REAL_CLIENT_SKIP_INSTALL:-0}" != "1" ]; then
  verify_senpi_markers
fi
