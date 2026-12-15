#!/usr/bin/env node
/**
 * Checks freshness and structural consistency of cc-lb's Codex model catalog
 * client version and cold-start plan_type seed.
 *
 * Usage:
 *   node scripts/check-codex-catalog-freshness.mjs [--online] [--json]
 *
 * Exit codes:
 *   0 - up to date / consistent
 *   1 - drift detected (caller or CI workflow should open/update a tracking issue)
 *   2 - check execution error (file parse failure or upstream lookup failure)
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..");

const args = new Set(process.argv.slice(2));
const online = args.has("--online");
const jsonOutput = args.has("--json");

const modelsRsPath = path.join(
  repoRoot,
  "crates/cc-lb-engine/src/openai_compat/models.rs",
);
const catalogRsPath = path.join(
  repoRoot,
  "crates/cc-lb-control/src/codex_model_catalog.rs",
);

function fail(message, code = 2) {
  if (jsonOutput) {
    console.log(JSON.stringify({ ok: false, error: message }, null, 2));
  } else {
    console.error(`ERROR: ${message}`);
  }
  process.exit(code);
}

function parseSemver(v) {
  const m = /^(\d+)\.(\d+)\.(\d+)/.exec(v.trim());
  if (!m) return null;
  return [Number(m[1]), Number(m[2]), Number(m[3])];
}

function compareSemver(a, b) {
  for (let i = 0; i < 3; i++) {
    if (a[i] !== b[i]) return a[i] - b[i];
  }
  return 0;
}

const modelsRs = fs.readFileSync(modelsRsPath, "utf8");
const versionMatch = /pub const CODEX_CATALOG_CLIENT_VERSION:\s*&str\s*=\s*"([^"]+)"/.exec(
  modelsRs,
);
if (!versionMatch) {
  fail(`Could not find CODEX_CATALOG_CLIENT_VERSION in ${modelsRsPath}`);
}
const currentClientVersion = versionMatch[1];
const currentParsed = parseSemver(currentClientVersion);
if (!currentParsed) {
  fail(`Invalid semver in CODEX_CATALOG_CLIENT_VERSION: ${currentClientVersion}`);
}

const catalogRs = fs.readFileSync(catalogRsPath, "utf8");
const requiredMarkers = [
  "pub fn cold_start_plan_supports_service_tier(",
  '"ultrafast"',
  '"priority"',
  '"pro" => Some(true)',
  '"prolite" | "team" | "plus" | "free" | "go" | "business" => Some(false)',
];
const missingMarkers = requiredMarkers.filter((m) => !catalogRs.includes(m));
if (missingMarkers.length > 0) {
  fail(
    `Missing expected cold-start seed markers in ${catalogRsPath}: ${missingMarkers.join(", ")}`,
  );
}

const report = {
  ok: true,
  driftDetected: false,
  currentClientVersion,
  latestClientVersion: null,
  onlineChecked: online,
  findings: [],
};

if (online) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 10_000);
  try {
    const res = await fetch("https://registry.npmjs.org/@openai/codex/latest", {
      headers: { Accept: "application/json" },
      signal: controller.signal,
    });
    if (!res.ok) {
      fail(`npm registry lookup returned HTTP ${res.status}`);
    }
    const pkg = await res.json();
    const latest = typeof pkg.version === "string" ? pkg.version.trim() : "";
    const latestParsed = parseSemver(latest);
    if (!latestParsed) {
      fail(`Unexpected @openai/codex version from npm registry: ${latest}`);
    }
    report.latestClientVersion = latest;
    if (compareSemver(currentParsed, latestParsed) < 0) {
      report.ok = false;
      report.driftDetected = true;
      report.findings.push({
        kind: "client_version_behind",
        file: "crates/cc-lb-engine/src/openai_compat/models.rs",
        current: currentClientVersion,
        latest,
        action: `Bump CODEX_CATALOG_CLIENT_VERSION from ${currentClientVersion} to ${latest}`,
      });
    }
  } catch (err) {
    fail(`Online freshness check failed: ${err instanceof Error ? err.message : String(err)}`);
  } finally {
    clearTimeout(timer);
  }
}

if (jsonOutput) {
  console.log(JSON.stringify(report, null, 2));
} else if (report.driftDetected) {
  console.log("Codex catalog freshness drift detected:");
  for (const f of report.findings) {
    console.log(`- [${f.kind}] ${f.action} (${f.file})`);
  }
} else {
  console.log(
    `Codex catalog freshness OK (CODEX_CATALOG_CLIENT_VERSION=${currentClientVersion}${
      report.latestClientVersion ? `, latest=${report.latestClientVersion}` : ""
    })`,
  );
}

process.exit(report.driftDetected ? 1 : 0);
