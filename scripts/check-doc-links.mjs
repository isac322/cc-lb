#!/usr/bin/env node
// Verify living documentation relative links, heading anchors, Starlight /docs/ routes,
// and site install/release version references against Cargo.toml.
//
// Uses only Node standard library modules so both `bun` and `node` can execute it
// without installing dependencies or building `site/dist`.

import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const EXPLICIT_LIVING_DOCS = [
  'README.md',
  'AGENTS.md',
  'PRODUCT.md',
  'web/PRODUCT.md',
  'web/DESIGN.md',
  'docs/cache-keepalive-operator.md',
  'docs/consistency-contract.md',
  'docs/federation.md',
  'docs/metrics-live-tail.md',
  'docs/plugin-author-guide.md',
  'docs/runtime-management.md',
  'docs/scheduler.md',
  'docs/upstream-warmup.md',
];

function collectFiles(repoRoot, relativeDir, extensions) {
  const absDir = path.join(repoRoot, relativeDir);
  if (!existsSync(absDir) || !statSync(absDir).isDirectory()) return [];
  const results = [];
  for (const entry of readdirSync(absDir, { withFileTypes: true })) {
    const rel = path.posix.join(relativeDir, entry.name);
    if (entry.isDirectory()) {
      results.push(...collectFiles(repoRoot, rel, extensions));
    } else if (
      entry.isFile() &&
      extensions.some((ext) => entry.name.toLowerCase().endsWith(ext))
    ) {
      results.push(rel);
    }
  }
  return results.sort();
}

export function collectLivingDocPaths(repoRoot) {
  const paths = new Set();
  for (const rel of EXPLICIT_LIVING_DOCS) {
    if (existsSync(path.join(repoRoot, rel))) paths.add(rel);
  }
  for (const rel of collectFiles(repoRoot, 'docs/runbook', ['.md'])) paths.add(rel);
  for (const rel of collectFiles(repoRoot, 'site/src/content/docs', ['.md', '.mdx'])) {
    paths.add(rel);
  }
  return [...paths].sort();
}

export function stripFencedCodeBlocks(markdown) {
  const lines = markdown.split(/\r?\n/);
  const out = [];
  let fence = null;
  for (const line of lines) {
    const trimmed = line.trimStart();
    if (!fence) {
      const open = trimmed.match(/^(`{3,}|~{3,})/);
      if (open) {
        fence = { char: open[1][0], len: open[1].length };
        out.push('');
        continue;
      }
      out.push(line);
    } else {
      const close = trimmed.match(/^(`{3,}|~{3,})\s*$/);
      if (close && close[1][0] === fence.char && close[1].length >= fence.len) {
        fence = null;
      }
      out.push('');
    }
  }
  return out.join('\n');
}

function stripInlineCode(line) {
  let out = '';
  let i = 0;
  while (i < line.length) {
    if (line[i] === '`') {
      let ticks = 0;
      while (i + ticks < line.length && line[i + ticks] === '`') ticks += 1;
      const closeIndex = line.indexOf('`'.repeat(ticks), i + ticks);
      if (closeIndex !== -1) {
        i = closeIndex + ticks;
        continue;
      }
    }
    out += line[i];
    i += 1;
  }
  return out;
}

function cleanHeadingText(raw) {
  return raw
    .replace(/\s+#+\s*$/, '')
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/`([^`]*)`/g, '$1')
    .replace(/<[^>]+>/g, '')
    .replace(/[*_~]/g, (ch) => (ch === '_' ? '_' : ''))
    .trim();
}

export function githubSlug(headingText) {
  return headingText
    .toLowerCase()
    .replace(/[^\p{L}\p{N}_ -]/gu, '')
    .replace(/ /g, '-');
}

export function extractAnchors(markdown) {
  const anchors = new Set();
  const seenCounts = new Map();
  const body = stripFencedCodeBlocks(markdown);

  for (const line of body.split(/\r?\n/)) {
    const heading = line.match(/^\s{0,3}#{1,6}\s+(.+?)\s*$/);
    if (heading) {
      const base = githubSlug(cleanHeadingText(heading[1]));
      if (base) {
        const count = seenCounts.get(base) ?? 0;
        seenCounts.set(base, count + 1);
        anchors.add(count === 0 ? base : `${base}-${count}`);
      }
    }
    for (const attrMatch of line.matchAll(/\b(?:id|name)=["']([^"']+)["']/g)) {
      anchors.add(attrMatch[1]);
    }
  }
  return anchors;
}

function parseFrontmatterSlug(markdown) {
  const match = markdown.match(/^---\r?\n([\s\S]*?)\r?\n---/);
  if (!match) return null;
  const slugLine = match[1].match(/^slug:\s*(.+?)\s*$/m);
  if (!slugLine) return null;
  return slugLine[1].replace(/^['"]|['"]$/g, '').trim();
}

function normalizeSiteRoute(route) {
  const stripped = route.replace(/\/+$/, '');
  return stripped || '/';
}

function buildSiteRouteIndex(repoRoot) {
  const routes = new Map();
  routes.set('/', { file: 'site/src/pages/index.astro', anchors: new Set() });

  const docsDir = 'site/src/content/docs';
  for (const rel of collectFiles(repoRoot, docsDir, ['.md', '.mdx'])) {
    const content = readFileSync(path.join(repoRoot, rel), 'utf8');
    const anchors = extractAnchors(content);
    const frontmatterSlug = parseFrontmatterSlug(content);

    let route;
    if (frontmatterSlug) {
      route = frontmatterSlug.startsWith('/') ? frontmatterSlug : `/${frontmatterSlug}`;
    } else {
      const sub = rel
        .slice(`${docsDir}/`.length)
        .replace(/\.(?:md|mdx)$/i, '')
        .replace(/(?:^|\/)index$/i, '');
      route = sub ? `/docs/${sub}` : '/docs';
    }
    routes.set(normalizeSiteRoute(route), { file: rel, anchors });
  }
  return routes;
}

function extractMarkdownLinks(markdown) {
  const body = stripFencedCodeBlocks(markdown);
  const links = [];
  const lines = body.split(/\r?\n/);

  lines.forEach((rawLine, index) => {
    const line = stripInlineCode(rawLine);
    let cursor = 0;
    while (cursor < line.length) {
      const openBracket = line.indexOf('[', cursor);
      if (openBracket === -1) break;
      const closeBracket = line.indexOf(']', openBracket + 1);
      if (closeBracket === -1) break;
      if (line[closeBracket + 1] !== '(') {
        cursor = openBracket + 1;
        continue;
      }

      let depth = 1;
      let pos = closeBracket + 2;
      while (pos < line.length && depth > 0) {
        if (line[pos] === '\\' && pos + 1 < line.length) {
          pos += 2;
          continue;
        }
        if (line[pos] === '(') depth += 1;
        else if (line[pos] === ')') depth -= 1;
        pos += 1;
      }
      if (depth !== 0) {
        cursor = closeBracket + 2;
        continue;
      }

      const rawInside = line.slice(closeBracket + 2, pos - 1).trim();
      cursor = pos;
      if (!rawInside) continue;

      let target = rawInside;
      if (target.startsWith('<')) {
        const endAngle = target.indexOf('>');
        if (endAngle !== -1) target = target.slice(1, endAngle);
      } else {
        target = target.split(/\s+/)[0];
      }
      if (target) links.push({ line: index + 1, target });
    }
  });
  return links;
}

function readWorkspaceVersion(repoRoot) {
  const cargoPath = path.join(repoRoot, 'Cargo.toml');
  if (!existsSync(cargoPath)) return null;
  const text = readFileSync(cargoPath, 'utf8');
  const section = text.match(/\[workspace\.package\]([\s\S]*?)(?:\r?\n\[|$)/);
  if (!section) return null;
  const ver = section[1].match(/^\s*version\s*=\s*"([^"]+)"/m);
  return ver ? ver[1] : null;
}

function checkSiteVersionLiterals(repoRoot, workspaceVersion, failures) {
  if (!workspaceVersion) return;
  const siteFiles = [
    ...collectFiles(repoRoot, 'site/src/pages', ['.astro', '.md', '.mdx']),
    ...collectFiles(repoRoot, 'site/src/content/docs', ['.md', '.mdx']).filter(
      (rel) => !rel.startsWith('site/src/content/docs/reference/source/'),
    ),
  ];

  const versionPatterns = [
    {
      label: 'container image tag',
      regex: /ghcr\.io\/isac322\/cc-lb:v?(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)/g,
    },
    {
      label: 'GitHub release tag URL',
      regex: /\/releases\/(?:tag|download)\/(?:cc-lb-)?v(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)/g,
    },
    {
      label: 'release archive filename',
      regex: /\bcc-lb[- ]v?(\d+\.\d+\.\d+)(?:-[0-9A-Za-z_.-]+)?\.(?:tar\.gz|zip)\b/g,
    },
  ];

  for (const rel of siteFiles) {
    const lines = readFileSync(path.join(repoRoot, rel), 'utf8').split(/\r?\n/);
    lines.forEach((line, index) => {
      if (/Real cc-lb [\d.]+ UI/i.test(line)) return;
      for (const { label, regex } of versionPatterns) {
        regex.lastIndex = 0;
        for (const match of line.matchAll(regex)) {
          if (match[1] !== workspaceVersion) {
            failures.push(
              `${rel}:${index + 1}: hardcoded ${label} version '${match[1]}' does not match Cargo.toml workspace version '${workspaceVersion}'`,
            );
          }
        }
      }
    });
  }
}

export function checkDocLinks({ repoRoot }) {
  const failures = [];
  const docPaths = collectLivingDocPaths(repoRoot);
  const siteRoutes = buildSiteRouteIndex(repoRoot);
  const anchorCache = new Map();

  function getFileAnchors(relPath) {
    if (!anchorCache.has(relPath)) {
      const content = readFileSync(path.join(repoRoot, relPath), 'utf8');
      anchorCache.set(relPath, extractAnchors(content));
    }
    return anchorCache.get(relPath);
  }

  for (const relPath of docPaths) {
    const content = readFileSync(path.join(repoRoot, relPath), 'utf8');
    const links = extractMarkdownLinks(content);

    for (const { line, target } of links) {
      if (/^(?:https?:|mailto:|tel:|data:)/i.test(target)) continue;

      const hashIndex = target.indexOf('#');
      const rawPath = hashIndex === -1 ? target : target.slice(0, hashIndex);
      const fragment = hashIndex === -1 ? '' : decodeURIComponent(target.slice(hashIndex + 1));

      if (!rawPath) {
        if (fragment && !getFileAnchors(relPath).has(fragment)) {
          failures.push(`${relPath}:${line}: broken same-file anchor '#${fragment}'`);
        }
        continue;
      }

      if (rawPath.startsWith('/')) {
        if (rawPath === '/' || rawPath === '/docs' || rawPath.startsWith('/docs/')) {
          const entry = siteRoutes.get(normalizeSiteRoute(rawPath));
          if (!entry) {
            failures.push(`${relPath}:${line}: broken site route '${target}'`);
          } else if (fragment && !entry.anchors.has(fragment)) {
            failures.push(
              `${relPath}:${line}: broken site anchor '#${fragment}' on route '${rawPath}' (${entry.file})`,
            );
          }
        } else {
          const sitePublicCandidate = path.join(repoRoot, 'site/public', rawPath.slice(1));
          const repoCandidate = path.join(repoRoot, rawPath.slice(1));
          if (!existsSync(sitePublicCandidate) && !existsSync(repoCandidate)) {
            failures.push(`${relPath}:${line}: broken root-relative target '${target}'`);
          }
        }
        continue;
      }

      const decodedPath = decodeURIComponent(rawPath);
      const resolved = path.posix.normalize(
        path.posix.join(path.posix.dirname(relPath), decodedPath),
      );
      if (resolved.startsWith('..')) {
        failures.push(`${relPath}:${line}: link escapes repository root '${target}'`);
        continue;
      }

      const absTarget = path.join(repoRoot, resolved);
      if (!existsSync(absTarget)) {
        failures.push(`${relPath}:${line}: broken relative link '${target}' (missing ${resolved})`);
        continue;
      }

      if (fragment && statSync(absTarget).isFile() && /\.(?:md|mdx)$/i.test(resolved)) {
        if (!getFileAnchors(resolved).has(fragment)) {
          failures.push(
            `${relPath}:${line}: broken relative anchor '#${fragment}' in ${resolved}`,
          );
        }
      }
    }
  }

  checkSiteVersionLiterals(repoRoot, readWorkspaceVersion(repoRoot), failures);
  return { checkedFiles: docPaths.length, failures };
}

function parseArgs(argv) {
  let rootArg;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--root') {
      rootArg = argv[++i];
      if (!rootArg) {
        console.error('FAIL --root requires a directory');
        process.exit(1);
      }
    } else if (arg.startsWith('--root=')) {
      rootArg = arg.slice('--root='.length);
      if (!rootArg) {
        console.error('FAIL --root requires a directory');
        process.exit(1);
      }
    } else {
      console.error(`FAIL unknown argument '${arg}'`);
      process.exit(1);
    }
  }
  return rootArg;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const scriptDir = path.dirname(fileURLToPath(import.meta.url));
  const rootArg = parseArgs(process.argv.slice(2));
  const repoRoot = path.resolve(rootArg ?? path.join(scriptDir, '..'));
  const { checkedFiles, failures } = checkDocLinks({ repoRoot });
  if (failures.length > 0) {
    for (const failure of failures) console.error(`FAIL ${failure}`);
    console.error(`doc-links: ${failures.length} failure(s) across ${checkedFiles} files`);
    process.exit(1);
  }
  console.log(`doc-links: verified ${checkedFiles} living documentation files with 0 broken links or stale versions`);
}
