import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

function findRepoRoot() {
  const candidates = [
    path.dirname(fileURLToPath(import.meta.url)),
    process.cwd(),
  ];
  for (const start of candidates) {
    let dir = path.resolve(start);
    for (let depth = 0; depth < 8; depth += 1) {
      if (
        existsSync(path.join(dir, 'Cargo.toml')) &&
        existsSync(path.join(dir, 'crates', 'cc-lb-plugin-wire', 'Cargo.toml'))
      ) {
        return dir;
      }
      const parent = path.dirname(dir);
      if (parent === dir) break;
      dir = parent;
    }
  }
  throw new Error('Could not locate cc-lb repository root with Cargo.toml');
}

const REPO_ROOT = findRepoRoot();
const CARGO_TOML_PATH = path.join(REPO_ROOT, 'Cargo.toml');

const cargoToml = readFileSync(CARGO_TOML_PATH, 'utf8');

function extractWorkspaceVersion(toml) {
  const match =
    /\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"/m.exec(toml);
  if (!match) {
    throw new Error(
      `Could not read [workspace.package].version from ${CARGO_TOML_PATH}`,
    );
  }
  return match[1];
}

function extractCratePackageVersion(crateName) {
  const manifestPath = path.join(REPO_ROOT, 'crates', crateName, 'Cargo.toml');
  const toml = readFileSync(manifestPath, 'utf8');
  const match = /\[package\][\s\S]*?^version\s*=\s*"([^"]+)"/m.exec(toml);
  if (!match) {
    throw new Error(`Could not read [package].version from ${manifestPath}`);
  }
  return match[1];
}

export const serverVersion = extractWorkspaceVersion(cargoToml);

export const pluginVersions = {
  wire: extractCratePackageVersion('cc-lb-plugin-wire'),
  pdk: extractCratePackageVersion('cc-lb-pdk-wasmtime'),
  runtime: extractCratePackageVersion('cc-lb-runtime-wasmtime'),
  conformance: extractCratePackageVersion('cc-lb-plugin-conformance'),
};

export const SITE_VERSION_PLACEHOLDERS = {
  '{{CC_LB_VERSION}}': serverVersion,
  '{{PLUGIN_WIRE_VERSION}}': pluginVersions.wire,
  '{{PLUGIN_PDK_VERSION}}': pluginVersions.pdk,
  '{{PLUGIN_RUNTIME_VERSION}}': pluginVersions.runtime,
  '{{PLUGIN_CONFORMANCE_VERSION}}': pluginVersions.conformance,
};

export function replaceVersionPlaceholders(input) {
  let out = input;
  for (const [token, value] of Object.entries(SITE_VERSION_PLACEHOLDERS)) {
    if (out.includes(token)) {
      out = out.replaceAll(token, value);
    }
  }
  return out;
}
