#!/usr/bin/env node
/**
 * Checks the Codex client version, plan seed, and generated image model ID.
 *
 * Usage:
 *   node scripts/check-codex-catalog-freshness.mjs [--online] [--update-image-model] [--json]
 *
 * --online checks npm's latest version and the image ID at the pinned tag.
 * --update-image-model regenerates the image ID from the pinned tag, even
 * without --online. It never changes the pinned client version.
 *
 * Exit codes: 0 consistent, 1 drift detected, 2 check failed.
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const modelsRsPath = "crates/cc-lb-engine/src/openai_compat/models.rs";
const catalogRsPath = "crates/cc-lb-control/src/codex_model_catalog.rs";
const imageModelPath = "crates/cc-lb-engine/src/openai_compat/codex_image_model.txt";
const clientVersionName = "CODEX_CATALOG_CLIENT_VERSION";
const modelIdPattern = "[A-Za-z0-9][A-Za-z0-9._:-]*";
const requiredMarkers = [
  "pub fn cold_start_plan_supports_service_tier(",
  '"ultrafast"',
  '"priority"',
  '"pro" => Some(true)',
  '"prolite" | "team" | "plus" | "free" | "go" | "business" => Some(false)',
];

function parseVersion(version) {
  const match = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.exec(version);
  if (!match || match[0] !== version) return null;
  const parts = match.slice(1).map(Number);
  return parts.every(Number.isSafeInteger) ? parts : null;
}

function compareVersions(a, b) {
  for (let i = 0; i < 3; i++) {
    if (a[i] !== b[i]) return a[i] - b[i];
  }
  return 0;
}

// Tokenize only enough Rust to read literal module-level constants without
// mistaking comments, strings, or nested items for declarations.
function* rustTokens(source) {
  const pattern = new RegExp([
    String.raw`\s+|//[^\r\n]*|/\*`,
    String.raw`[bc]?r(#*)"`,
    String.raw`[bc]?"(?:\\[\s\S]|[^"\\])*"`,
    String.raw`b?'(?:\\(?:u\{[\da-fA-F_]+\}|x[\da-fA-F]{2}|[\s\S])|[^'\\\r\n])'`,
    String.raw`(?:r#)?[_\p{ID_Start}][_\p{ID_Continue}]*`,
    String.raw`[\s\S]`,
  ].join("|"), "uy");
  const comment = /\/\*|\*\//g;
  while (pattern.lastIndex < source.length) {
    const [token, hashes] = pattern.exec(source);
    if (token === "/*") {
      comment.lastIndex = pattern.lastIndex;
      let depth = 1;
      while (depth > 0) {
        const delimiter = comment.exec(source)?.[0];
        if (!delimiter) throw new Error("Unterminated Rust block comment");
        depth += delimiter === "/*" ? 1 : -1;
      }
      pattern.lastIndex = comment.lastIndex;
    } else if (hashes !== undefined) {
      const closing = `"${hashes}`;
      const end = source.indexOf(closing, pattern.lastIndex);
      if (end === -1) throw new Error("Unterminated Rust raw string");
      pattern.lastIndex = end + closing.length;
      yield token;
    } else if (token === '"') {
      throw new Error("Unterminated Rust string");
    } else if (!token.startsWith("//") && !/^\s/.test(token)) {
      yield token;
    }
  }
}

function readRustStringConstant(source, name, valuePattern) {
  const tokens = rustTokens(source);
  let depth = 0;
  let previous;
  let value;
  const literal = new RegExp(`^"(${valuePattern})"$`);
  for (const token of tokens) {
    if (depth === 0 && previous === "const" && (token === name || token === `r#${name}`)) {
      if (value !== undefined) throw new Error(`Found more than one ${name} declaration`);
      const validType = [":", "&", "str", "="].every((part) => tokens.next().value === part);
      const match = validType && literal.exec(tokens.next().value ?? "");
      if (!match || tokens.next().value !== ";") {
        throw new Error(`Expected ${name} to be a literal &str constant`);
      }
      value = match[1];
    }
    if (token === "{" || token === "(" || token === "[") depth++;
    if (token === "}" || token === ")" || token === "]") depth--;
    previous = token;
  }
  if (value === undefined) throw new Error(`Could not find ${name} declaration`);
  return value;
}

async function fetchSource(fetchImpl, url, accept, description, read) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 10_000);
  try {
    const response = await fetchImpl(url, {
      headers: { Accept: accept },
      redirect: "error",
      signal: controller.signal,
    });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    return await read(response);
  } catch (error) {
    throw new Error(`${description}: ${error.message}`, { cause: error });
  } finally {
    clearTimeout(timer);
  }
}

export async function checkCodexCatalogFreshness({
  repoRoot,
  online = false,
  updateImageModel = false,
  fetchImpl = fetch,
  files = fs,
}) {
  const readFile = (file) => files.readFileSync(path.join(repoRoot, file), "utf8");

  const currentClientVersion = readRustStringConstant(
    readFile(modelsRsPath),
    clientVersionName,
    "[0-9.]+",
  );
  const currentParsed = parseVersion(currentClientVersion);
  if (!currentParsed) {
    throw new Error(`Invalid release version in ${clientVersionName}: ${currentClientVersion}`);
  }

  const catalogRs = readFile(catalogRsPath);
  const missingMarkers = requiredMarkers.filter((marker) => !catalogRs.includes(marker));
  if (missingMarkers.length > 0) {
    throw new Error(`Missing expected cold-start seed markers in ${catalogRsPath}: ${missingMarkers.join(", ")}`);
  }

  const findings = [];
  let latestClientVersion = null;
  if (online) {
    const pkg = await fetchSource(
      fetchImpl,
      "https://registry.npmjs.org/@openai/codex/latest",
      "application/json",
      "Could not check latest Codex version on npm",
      (response) => response.json(),
    );
    latestClientVersion = typeof pkg.version === "string" ? pkg.version.trim() : "";
    const latestParsed = parseVersion(latestClientVersion);
    if (!latestParsed) {
      throw new Error(`Unexpected @openai/codex version from npm: ${latestClientVersion}`);
    }
    if (compareVersions(currentParsed, latestParsed) < 0) {
      findings.push({
        kind: "client_version_behind",
        file: modelsRsPath,
        current: currentClientVersion,
        latest: latestClientVersion,
        action: `Bump ${clientVersionName} from ${currentClientVersion} to ${latestClientVersion}`,
      });
    }
  }

  let expectedImageModel = null;
  if (online || updateImageModel) {
    const tag = `rust-v${currentClientVersion}`;
    expectedImageModel = await fetchSource(
      fetchImpl,
      `https://raw.githubusercontent.com/openai/codex/${tag}/codex-rs/ext/image-generation/src/tool.rs`,
      "text/plain",
      `Could not read Codex ${tag} image model`,
      async (response) => readRustStringConstant(await response.text(), "IMAGE_MODEL", modelIdPattern),
    );
  }

  let imageModelFile = "";
  try {
    imageModelFile = readFile(imageModelPath);
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
  }
  const canonicalModelFile = new RegExp(`^(${modelIdPattern})\\n$`).exec(imageModelFile);
  let imageModel = canonicalModelFile?.[0] === imageModelFile ? canonicalModelFile[1] : null;
  const imageModelDrift = imageModel === null
    || (expectedImageModel !== null && imageModel !== expectedImageModel);
  let imageModelUpdated = false;
  if (imageModelDrift) {
    if (updateImageModel) {
      files.writeFileSync(path.join(repoRoot, imageModelPath), `${expectedImageModel}\n`, "utf8");
      imageModel = expectedImageModel;
      imageModelUpdated = true;
    } else {
      findings.push({
        kind: "image_model_drift",
        file: imageModelPath,
        current: imageModel,
        expected: expectedImageModel,
        action: "Run node scripts/check-codex-catalog-freshness.mjs --update-image-model",
      });
    }
  }

  return {
    ok: findings.length === 0,
    driftDetected: findings.length > 0,
    currentClientVersion,
    latestClientVersion,
    onlineChecked: online,
    imageModel,
    expectedImageModel,
    imageModelUpdated,
    findings,
  };
}

const scriptPath = fileURLToPath(import.meta.url);
if (process.argv[1] && path.resolve(process.argv[1]) === scriptPath) {
  const args = new Set(process.argv.slice(2));
  const jsonOutput = args.has("--json");
  try {
    for (const arg of args) {
      if (arg !== "--json" && arg !== "--online" && arg !== "--update-image-model") {
        throw new Error(`Unknown argument: ${arg}`);
      }
    }
    const report = await checkCodexCatalogFreshness({
      repoRoot: path.resolve(path.dirname(scriptPath), ".."),
      online: args.has("--online"),
      updateImageModel: args.has("--update-image-model"),
    });
    if (jsonOutput) {
      console.log(JSON.stringify(report, null, 2));
    } else {
      if (report.imageModelUpdated) {
        console.log(`Updated ${imageModelPath} to ${report.imageModel}`);
      }
      if (report.driftDetected) {
        console.log("Codex catalog freshness drift detected:");
        for (const { kind, action, file } of report.findings) {
          console.log(`- [${kind}] ${action} (${file})`);
        }
      } else {
        console.log(`Codex catalog freshness OK (${clientVersionName}=${report.currentClientVersion}${
          report.latestClientVersion ? `, latest=${report.latestClientVersion}` : ""
        }, image model=${report.imageModel})`);
      }
    }
    process.exitCode = report.driftDetected ? 1 : 0;
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (jsonOutput) {
      console.log(JSON.stringify({ ok: false, error: message }, null, 2));
    } else {
      console.error(`ERROR: ${message}`);
    }
    process.exitCode = 2;
  }
}
