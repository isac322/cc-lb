import { describe, expect, test } from 'bun:test';

import { checkChangelog, OPT_OUT_LABEL, unreleasedSection } from './check-changelog.mjs';

const base = '# Changelog\n\n## [Unreleased]\n\n### Fixed\n- Old fix.\n\n## [2.2.1] - 2026-11-04\n\n### Fixed\n- Released fix.\n';
const withEntry = base.replace('- Old fix.', '- Old fix.\n- New fix.');
const releasedEdit = base.replace('- Released fix.', '- Released fix, reworded.');
const code = ['crates/cc-lb-engine/src/lifecycle.rs'];

describe('checkChangelog', () => {
  test('fails when shipped code changes without an Unreleased entry', () => {
    const result = checkChangelog({
      files: [...code, 'web/src/routes/logs.tsx', 'deploy/helm/cc-lb/values.yaml'],
      baseChangelog: base,
      headChangelog: base,
    });
    expect(result).toEqual({
      ok: false,
      shipped: [...code, 'web/src/routes/logs.tsx', 'deploy/helm/cc-lb/values.yaml'],
    });
  });

  test('passes when the Unreleased section changes', () => {
    expect(checkChangelog({ files: [...code, 'CHANGELOG.md'], baseChangelog: base, headChangelog: withEntry }).ok).toBe(
      true,
    );
  });

  test('an edit to a released section does not count', () => {
    const result = checkChangelog({ files: [...code, 'CHANGELOG.md'], baseChangelog: base, headChangelog: releasedEdit });
    expect(result).toEqual({ ok: false, shipped: code });
  });

  test('ignores tests, fixtures, docs, CI, and scripts', () => {
    const result = checkChangelog({
      files: [
        'crates/cc-lb-engine/tests/upstream_affinity.rs',
        'crates/cc-lb-engine/src/lifecycle/tests.rs',
        'crates/cc-lb-admin/src/subscription_quotas/series_tests.rs',
        'crates/cc-lb-pdk-wasmtime/README.md',
        'crates/cc-lb-plugin-wire/CHANGELOG.md',
        'web/src/components/AuthRequiredGate.test.tsx',
        'web/e2e/overview.spec.ts',
        'web/playwright.config.ts',
        'plugins/test-fixtures/echo/src/lib.rs',
        'docs/runtime-management.md',
        '.github/workflows/ci.yml',
        'scripts/check-doc-links.mjs',
        'site/src/pages/index.astro',
      ],
      baseChangelog: base,
      headChangelog: base,
    });
    expect(result.ok).toBe(true);
  });

  test('the opt-out label and bot branches pass without an entry', () => {
    const args = { files: code, baseChangelog: base, headChangelog: base };
    expect(checkChangelog({ ...args, labels: [OPT_OUT_LABEL] }).ok).toBe(true);
    expect(checkChangelog({ ...args, headRef: 'release-plz-2026-12-17T16-14-09Z' }).ok).toBe(true);
    expect(checkChangelog({ ...args, headRef: 'dependabot/cargo/cargo-workspace-1' }).ok).toBe(true);
    expect(checkChangelog({ ...args, labels: ['enhancement'], headRef: 'fix/foo' }).ok).toBe(false);
  });

  test('unreleasedSection stops at the next release heading', () => {
    expect(unreleasedSection(base)).toBe('### Fixed\n- Old fix.');
    expect(unreleasedSection('# Changelog\n\n## [Unreleased]\n\n- Only.\n')).toBe('- Only.');
    expect(unreleasedSection('# Changelog\n')).toBe('');
  });
});
