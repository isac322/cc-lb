import { expect, test } from "bun:test";
import path from "node:path";

import { checkCodexCatalogFreshness } from "./check-codex-catalog-freshness.mjs";

const repoRoot = "/workspace";
const modelsPath = "crates/cc-lb-engine/src/openai_compat/models.rs";
const catalogPath = "crates/cc-lb-control/src/codex_model_catalog.rs";
const imagePath = "crates/cc-lb-engine/src/openai_compat/codex_image_model.txt";
const latestUrl = "https://registry.npmjs.org/@openai/codex/latest";
const pinnedUrl = "https://raw.githubusercontent.com/openai/codex/rust-v0.173.0/codex-rs/ext/image-generation/src/tool.rs";

function fixture({ version = "0.173.0", image = "image-old\n" } = {}) {
  const data = new Map([
    [modelsPath, `pub const CODEX_CATALOG_CLIENT_VERSION: &str = "${version}";`],
    [catalogPath, `pub fn cold_start_plan_supports_service_tier(
      "ultrafast" "priority" "pro" => Some(true)
      "prolite" | "team" | "plus" | "free" | "go" | "business" => Some(false)`],
  ]);
  if (image !== null) data.set(imagePath, image);
  const writes = [];
  const files = {
    readFileSync(file) {
      const relative = path.relative(repoRoot, file);
      if (data.has(relative)) return data.get(relative);
      throw Object.assign(new Error(`Missing ${relative}`), { code: "ENOENT" });
    },
    writeFileSync(file, contents) {
      const relative = path.relative(repoRoot, file);
      writes.push([relative, contents]);
      data.set(relative, contents);
    },
  };
  return { repoRoot, files, writes };
}

function upstream(source, latest = "0.174.0") {
  return async (url) => {
    if (url === latestUrl) return Response.json({ version: latest });
    expect(url).toBe(pinnedUrl);
    return new Response(source);
  };
}

function unexpectedFetch() {
  throw new Error("Unexpected fetch");
}

test("online check reports both npm drift and the image ID at the pinned tag without writing", async () => {
  const local = fixture();
  const report = await checkCodexCatalogFreshness({
    ...local,
    online: true,
    fetchImpl: upstream('const IMAGE_MODEL: &str = "image-new";'),
  });

  expect(report.findings).toEqual([
    expect.objectContaining({ kind: "client_version_behind", current: "0.173.0", latest: "0.174.0" }),
    expect.objectContaining({ kind: "image_model_drift", current: "image-old", expected: "image-new" }),
  ]);
  expect(local.writes).toEqual([]);
});

test("updating the artifact does not clear npm version drift", async () => {
  const local = fixture();
  const options = {
    ...local,
    online: true,
    fetchImpl: upstream('const IMAGE_MODEL: &str = "image-new";'),
  };
  const updated = await checkCodexCatalogFreshness({ ...options, updateImageModel: true });
  const checked = await checkCodexCatalogFreshness(options);

  expect(checked.findings.map(({ kind }) => kind)).toEqual(["client_version_behind"]);
  expect(updated.findings).toEqual(checked.findings);
  expect(local.writes).toEqual([[imagePath, "image-new\n"]]);
});

test("update ignores decoys and saves one canonical line from the pinned source", async () => {
  const local = fixture({ image: null });
  const source = String.raw`
    // const IMAGE_MODEL: &str = "comment";
    /* nested /* comment */ const IMAGE_MODEL: &str = "block-comment"; */
    const IMAGE_MODEL_EXAMPLE: &str = r##"
      const IMAGE_MODEL: &str = "raw-string";
    "##;
    const DOC: &str = "const IMAGE_MODEL: &str = \"string\";";
    mod example { const IMAGE_MODEL: &str = "other-module"; }
    pub(crate) const IMAGE_MODEL /* separator */ : &str =
      "image-new.1";
  `;
  const options = {
    ...local,
    updateImageModel: true,
    async fetchImpl(url) {
      expect(url).toBe(pinnedUrl);
      return new Response(source);
    },
  };

  const first = await checkCodexCatalogFreshness(options);
  const second = await checkCodexCatalogFreshness(options);
  expect(first.driftDetected).toBe(false);
  expect(first.imageModelUpdated).toBe(true);
  expect(second.imageModelUpdated).toBe(false);
  expect(local.writes).toEqual([[imagePath, "image-new.1\n"]]);
});

test.each([
  ['const IMAGE_MODEL: &str = "first"; const r#IMAGE_MODEL: &str = "second";', /more than one IMAGE_MODEL/],
  ['const IMAGE_MODEL: &str = concat!("image", "-new");', /literal &str/],
  ['const IMAGE_MODEL: &str = "image-new".trim();', /literal &str/],
  ['const IMAGE_MODEL: &str = "invalid model id";', /literal &str/],
  ['const IMAGE_MODEL: &str = "image-new"; /* unterminated', /Unterminated Rust block comment/],
  ['const DOCUMENTATION: &str = r#"const IMAGE_MODEL: &str = "example";"#;', /Could not find IMAGE_MODEL/],
])("invalid or ambiguous declarations cannot update the artifact: %s", async (source, error) => {
  const local = fixture();
  await expect(checkCodexCatalogFreshness({
    ...local,
    updateImageModel: true,
    fetchImpl: upstream(source),
  })).rejects.toThrow(error);
  expect(local.writes).toEqual([]);
});

test("a failed pinned source lookup cannot update the artifact", async () => {
  const local = fixture();
  await expect(checkCodexCatalogFreshness({
    ...local,
    updateImageModel: true,
    fetchImpl: async () => new Response(null, { status: 404 }),
  })).rejects.toThrow(/rust-v0\.173\.0 image model: HTTP 404/);
  expect(local.writes).toEqual([]);
});

test("invalid release pins are rejected before requesting source", async () => {
  const local = fixture({ version: "0.173.00" });
  await expect(checkCodexCatalogFreshness({
    ...local,
    updateImageModel: true,
    fetchImpl: unexpectedFetch,
  })).rejects.toThrow(/Invalid release version/);
  expect(local.writes).toEqual([]);
});

test("offline check validates the canonical file without requesting source", async () => {
  const invalid = await checkCodexCatalogFreshness({
    ...fixture({ image: "image-old\n\n" }),
    fetchImpl: unexpectedFetch,
  });
  const valid = await checkCodexCatalogFreshness({ ...fixture(), fetchImpl: unexpectedFetch });
  expect(invalid.findings).toEqual([expect.objectContaining({ kind: "image_model_drift" })]);
  expect(valid.findings).toEqual([]);
});
