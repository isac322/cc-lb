#!/usr/bin/env bun
// Fails a pull request that changes shipped code without changing the
// `## [Unreleased]` section of the root CHANGELOG.md.
//
//   bun scripts/check-changelog.mjs origin/master   # locally, against the base branch
//   bun scripts/check-changelog.mjs HEAD^1          # CI, on the pull request merge commit
//
// Opt out with the `no-changelog` label when a change has no user-visible
// effect (pure refactor, internal tooling). CI passes the labels as a JSON
// array in PR_LABELS and the branch name in HEAD_REF.
import { execFileSync } from 'node:child_process';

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

// The text between `## [Unreleased]` and the next `## ` heading.
export function unreleasedSection(changelog) {
  const match = changelog.match(/^## \[Unreleased\][^\n]*\n([\s\S]*?)(?=^## |(?![\s\S]))/m);
  return match ? match[1].trim() : '';
}

export function checkChangelog({
  files,
  baseChangelog = '',
  headChangelog = '',
  labels = [],
  headRef = '',
}) {
  if (unreleasedSection(baseChangelog) !== unreleasedSection(headChangelog)) {
    return { ok: true, reason: 'Unreleased section updated' };
  }
  if (labels.includes(OPT_OUT_LABEL)) return { ok: true, reason: `labelled ${OPT_OUT_LABEL}` };
  if (EXEMPT_HEAD_REFS.some((re) => re.test(headRef))) {
    return { ok: true, reason: `exempt branch ${headRef}` };
  }
  const shipped = files.filter(isShipped);
  if (shipped.length === 0) return { ok: true, reason: 'no shipped code changed' };
  return { ok: false, shipped };
}

function git(...args) {
  return execFileSync('git', args, { encoding: 'utf8', maxBuffer: 64 << 20 });
}

function showOrEmpty(rev, path) {
  try {
    return git('show', `${rev}:${path}`);
  } catch {
    return '';
  }
}

if (import.meta.main) {
  const base = git('merge-base', process.argv[2] || 'origin/master', 'HEAD').trim();
  const result = checkChangelog({
    files: git('diff', '--name-only', base, 'HEAD').split('\n').filter(Boolean),
    baseChangelog: showOrEmpty(base, 'CHANGELOG.md'),
    headChangelog: showOrEmpty('HEAD', 'CHANGELOG.md'),
    labels: JSON.parse(process.env.PR_LABELS || '[]'),
    headRef: process.env.HEAD_REF || '',
  });
  if (result.ok) {
    console.log(`changelog: ok (${result.reason})`);
  } else {
    console.error(
      [
        'changelog: shipped code changed but the Unreleased section of CHANGELOG.md did not.',
        'Add an entry under "## [Unreleased]" describing the user-visible change,',
        `or add the "${OPT_OUT_LABEL}" label if nothing users or operators see changed.`,
        'Shipped files:',
        ...result.shipped.slice(0, 20).map((path) => `  ${path}`),
      ].join('\n'),
    );
    process.exit(1);
  }
}
