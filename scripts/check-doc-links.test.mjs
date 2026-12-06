import { describe, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { checkDocLinks } from './check-doc-links.mjs';

function makeTempRepo(files) {
  const dir = mkdtempSync(path.join(tmpdir(), 'cc-lb-doc-links-'));
  for (const [rel, content] of Object.entries(files)) {
    const abs = path.join(dir, rel);
    mkdirSync(path.dirname(abs), { recursive: true });
    writeFileSync(abs, content);
  }
  return dir;
}

describe('checkDocLinks', () => {
  test('passes on valid relative links, anchors, site routes, and matching Cargo version', () => {
    const dir = makeTempRepo({
      'Cargo.toml': '[workspace.package]\nversion = "2.2.1"\n',
      'README.md': '# Home\n\nSee [Guide](./docs/federation.md#setup-flow) and [Same](#home).\n',
      'docs/federation.md': '# Federation\n\n## Setup flow\n\nOK.\n',
      'site/src/content/docs/operations/federation.md':
        '---\ntitle: Federation\n---\n\nSee [Home](/docs/getting-started/#install-steps).\n',
      'site/src/content/docs/getting-started/index.md':
        '---\ntitle: Getting started\n---\n\n## Install steps\n\n`ghcr.io/isac322/cc-lb:v2.2.1`\n',
    });
    try {
      const result = checkDocLinks({ repoRoot: dir });
      expect(result.failures).toEqual([]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test('fails on broken relative file link, broken heading anchor, and broken /docs route', () => {
    const dir = makeTempRepo({
      'README.md':
        '# Home\n\n[Missing](./docs/missing.md)\n[Bad anchor](./docs/federation.md#missing-anchor)\n[Same bad](#no-such)\n',
      'docs/federation.md': '# Federation\n\n## Setup flow\n',
      'site/src/content/docs/index.md':
        '---\ntitle: Docs\n---\n\n[Bad route](/docs/does-not-exist/)\n',
    });
    try {
      const { failures } = checkDocLinks({ repoRoot: dir });
      expect(failures.some((msg) => msg.includes('broken relative link'))).toBe(true);
      expect(failures.some((msg) => msg.includes('broken relative anchor'))).toBe(true);
      expect(failures.some((msg) => msg.includes('broken same-file anchor'))).toBe(true);
      expect(failures.some((msg) => msg.includes("broken site route '/docs/does-not-exist/'"))).toBe(true);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test('ignores historical ADR files and preserves screenshot provenance label', () => {
    const dir = makeTempRepo({
      'Cargo.toml': '[workspace.package]\nversion = "2.2.1"\n',
      'docs/adr/0001-historical.md': '# Old ADR\n\n[Dead historical link](./removed.md#gone)\n',
      'site/src/pages/index.astro':
        '<div>Real cc-lb 1.0.1 UI</div>\n<code>ghcr.io/isac322/cc-lb:v2.2.1</code>\n',
    });
    try {
      const { failures } = checkDocLinks({ repoRoot: dir });
      expect(failures).toEqual([]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test('fails when site pages or non-source docs hardcode a stale release/install version', () => {
    const dir = makeTempRepo({
      'Cargo.toml': '[workspace.package]\nversion = "2.2.1"\n',
      'site/src/content/docs/getting-started/install.md': [
        '---',
        'title: Install',
        '---',
        '',
        'docker pull ghcr.io/isac322/cc-lb:v1.0.1',
        'https://github.com/isac322/cc-lb/releases/tag/cc-lb-v1.0.1',
        'https://github.com/isac322/cc-lb/releases/download/cc-lb-v2.2.1/cc-lb-v2.2.1-x86_64-unknown-linux-musl.tar.gz',
      ].join('\n'),
    });
    try {
      const { failures } = checkDocLinks({ repoRoot: dir });
      expect(failures.length).toBe(2);
      expect(failures[0]).toContain("container image tag version '1.0.1'");
      expect(failures[1]).toContain("GitHub release tag URL version '1.0.1'");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
