import { describe, expect, test } from 'bun:test';

import { checkChangelog, OPT_OUT_LABEL } from './check-changelog.mjs';

describe('checkChangelog', () => {
  test('fails when shipped code changes without a CHANGELOG entry', () => {
    const result = checkChangelog({
      files: ['crates/cc-lb-engine/src/lifecycle.rs', 'web/src/routes/logs.tsx', 'deploy/helm/cc-lb/values.yaml'],
    });
    expect(result.ok).toBe(false);
    expect(result.shipped).toEqual([
      'crates/cc-lb-engine/src/lifecycle.rs',
      'web/src/routes/logs.tsx',
      'deploy/helm/cc-lb/values.yaml',
    ]);
  });

  test('passes when the root CHANGELOG is updated alongside code', () => {
    expect(checkChangelog({ files: ['crates/cc-lb-admin/src/lib.rs', 'CHANGELOG.md'] }).ok).toBe(true);
  });

  test('a crate CHANGELOG does not count as the root CHANGELOG', () => {
    const result = checkChangelog({
      files: ['crates/cc-lb-plugin-wire/src/schema.rs', 'crates/cc-lb-plugin-wire/CHANGELOG.md'],
    });
    expect(result).toEqual({ ok: false, shipped: ['crates/cc-lb-plugin-wire/src/schema.rs'] });
  });

  test('ignores tests, fixtures, docs, CI, and scripts', () => {
    const result = checkChangelog({
      files: [
        'crates/cc-lb-engine/tests/upstream_affinity.rs',
        'crates/cc-lb-engine/src/lifecycle/tests.rs',
        'crates/cc-lb-admin/src/subscription_quotas/series_tests.rs',
        'crates/cc-lb-pdk-wasmtime/README.md',
        'web/src/components/AuthRequiredGate.test.tsx',
        'web/e2e/overview.spec.ts',
        'web/playwright.config.ts',
        'plugins/test-fixtures/echo/src/lib.rs',
        'docs/runtime-management.md',
        '.github/workflows/ci.yml',
        'scripts/check-doc-links.mjs',
        'site/src/pages/index.astro',
      ],
    });
    expect(result.ok).toBe(true);
  });

  test('the opt-out label and bot branches pass without an entry', () => {
    const files = ['crates/cc-lb-engine/src/lib.rs'];
    expect(checkChangelog({ files, labels: [OPT_OUT_LABEL] }).ok).toBe(true);
    expect(checkChangelog({ files, headRef: 'release-plz-2026-12-17T16-14-09Z' }).ok).toBe(true);
    expect(checkChangelog({ files, headRef: 'dependabot/cargo/cargo-workspace-1' }).ok).toBe(true);
    expect(checkChangelog({ files, labels: ['enhancement'], headRef: 'fix/foo' }).ok).toBe(false);
  });
});
