#!/usr/bin/env bun
// Fails a pull request that changes shipped code without updating the root
// CHANGELOG.md. Reads changed paths from stdin, one per line:
//
//   git diff --name-only origin/master...HEAD | bun scripts/check-changelog.mjs
//
// Opt out with the `no-changelog` label when a change has no user-visible
// effect (pure refactor, internal tooling). CI passes the labels as a JSON
// array in PR_LABELS and the branch name in HEAD_REF.

export const OPT_OUT_LABEL = 'no-changelog';

// Paths that end up in the server binary, image, chart, admin web, or plugins.
const SHIPPED = [
  /^crates\//,
  /^web\//,
  /^deploy\//,
  /^plugins\//,
  /^Dockerfile$/,
  /^config-schema\.json$/,
  /^Cargo\.(toml|lock)$/,
];

// Test code, fixtures, and prose inside shipped directories.
const NOT_SHIPPED = [
  /(^|\/)(tests?|benches|fixtures|test-fixtures|__tests__|e2e|qa)\//,
  /(^|\/)(tests|[^/]+_tests)\.rs$/,
  /\.(test|spec)\.[cm]?[jt]sx?$/,
  /^web\/(playwright|vitest)[^/]*$/,
  /\.md$/,
];

// Bots that cannot write prose; release PRs write the CHANGELOG themselves.
const EXEMPT_HEAD_REFS = [/^release-plz-/, /^dependabot\//];

export function isShipped(path) {
  return SHIPPED.some((re) => re.test(path)) && !NOT_SHIPPED.some((re) => re.test(path));
}

export function checkChangelog({ files, labels = [], headRef = '' }) {
  if (files.includes('CHANGELOG.md')) return { ok: true, reason: 'CHANGELOG.md updated' };
  if (labels.includes(OPT_OUT_LABEL)) return { ok: true, reason: `labelled ${OPT_OUT_LABEL}` };
  if (EXEMPT_HEAD_REFS.some((re) => re.test(headRef))) {
    return { ok: true, reason: `exempt branch ${headRef}` };
  }
  const shipped = files.filter(isShipped);
  if (shipped.length === 0) return { ok: true, reason: 'no shipped code changed' };
  return { ok: false, shipped };
}

if (import.meta.main) {
  const files = (await Bun.stdin.text())
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  const labels = JSON.parse(process.env.PR_LABELS || '[]');
  const result = checkChangelog({ files, labels, headRef: process.env.HEAD_REF || '' });
  if (result.ok) {
    console.log(`changelog: ok (${result.reason})`);
  } else {
    console.error(
      [
        'changelog: shipped code changed but CHANGELOG.md was not updated.',
        `Add an entry under "## [Unreleased]" describing the user-visible change,`,
        `or add the "${OPT_OUT_LABEL}" label if nothing users or operators see changed.`,
        'Shipped files:',
        ...result.shipped.slice(0, 20).map((path) => `  ${path}`),
      ].join('\n'),
    );
    process.exit(1);
  }
}
