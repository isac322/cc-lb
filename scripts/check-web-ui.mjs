#!/usr/bin/env bun
// Mechanical governance guard for the admin web SPA (`web/`):
// 1. Cross-harness instruction routing invariants (`CLAUDE.md`, `AGENTS.md`, `.claude/rules/web-ui.md`, no duplicate shims).
// 2. Doc parity (`web/PRODUCT.md` and `web/DESIGN.md` vs `web/src/index.css`, `web/src/routes/*.tsx`, and `src/` file refs).
// 3. Static TSX/TS UI primitive and token discipline (`Bun.Transpiler` intrinsic-tag check + comment-stripped pattern rules).

import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const DEFAULT_ROOT = path.resolve(HERE, '..');

const MAX_DESIGN_MD_BYTES = 40 * 1024;
const MAX_CLAUDE_WEB_RULE_BYTES = 2500;

const ALLOW_SELECT_FILES = new Set([
  'src/components/ui/Select.tsx',
  // Pre-existing dev-only floating design preview toolbar, not shipped product UI.
  'src/lib/previewControls.tsx',
]);
const ALLOW_H1_FILES = new Set([
  'src/components/ui/primitives.tsx',
  'src/components/AuthRequiredGate.tsx',
]);
const ALLOW_2XS_FILES = new Set(['src/components/layout/Sidebar.tsx']);

const IGNORE_COMMENT_RE = /(?:\/\/|\/\*)\s*ui-check-ignore:\s*\S/;
const PALETTE_COLOR_RE =
  /\b(?:text|bg|border|fill|stroke|ring|outline|divide|from|to|via|accent|decoration|shadow|caret)-(?:red|amber|orange|yellow|lime|green|emerald|teal|cyan|sky|blue|indigo|violet|purple|fuchsia|pink|rose|zinc|slate|gray|neutral|stone)-\d+\b/;
const RAW_WHITE_BLACK_RE =
  /\b(?:text|bg|border|fill|stroke|ring|outline|divide|from|to|via)-(?:white|black)\b/;
const HEX_COLOR_RE =
  /(?:^|[\s"'`(\[,:=])#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})(?=[\s"'`)\],;/]|$)/;

const BANNED_CLASS_RULES = [
  {
    name: 'banned-text-11px',
    re: /\btext-\[11px\]/,
    hint: 'Use text-caption (12px floor) instead of text-[11px].',
  },
  {
    name: 'banned-text-2xs',
    re: /\btext-2xs\b/,
    allowFiles: ALLOW_2XS_FILES,
    hint: 'text-2xs is reserved for the sidebar footer version line.',
  },
  {
    name: 'banned-heavy-weight',
    re: /\bfont-(?:bold|extrabold|black)\b/,
    hint: 'Max font weight in web/DESIGN.md is 600 (font-semibold).',
  },
  {
    name: 'banned-disabled-opacity',
    re: /\bdisabled:opacity-/,
    hint: 'Use the control-disabled utility instead of disabled:opacity-*.',
  },
  {
    name: 'banned-focus-ring',
    re: /\bfocus(?:-visible)?:ring(?:-|\b)/,
    hint: 'Use focus-visible:outline-2 outline-accent instead of focus rings.',
  },
  {
    name: 'banned-raw-palette',
    re: PALETTE_COLOR_RE,
    hint: 'Use semantic theme tokens instead of raw Tailwind palette classes.',
  },
  {
    name: 'banned-raw-white-black',
    re: RAW_WHITE_BLACK_RE,
    allowLine: (line, relPath) =>
      relPath === 'src/components/ui/primitives.tsx' &&
      line.includes('bg-danger-solid') &&
      !/\b(?:bg|border|fill|stroke|ring|outline|divide|from|to|via)-(?:white|black)\b|\btext-black\b/.test(
        line,
      ),
    hint: 'Use semantic theme tokens instead of raw white/black palette classes (only text-white on danger-solid in primitives.tsx is allowed).',
  },
  {
    name: 'banned-hex-color',
    re: HEX_COLOR_RE,
    hint: 'Use semantic theme tokens from src/index.css instead of hex color literals in TSX/TS.',
  },
];

function readIfFile(absPath) {
  if (!existsSync(absPath) || !statSync(absPath).isFile()) return null;
  return readFileSync(absPath, 'utf8');
}

function walkWebSourceFiles(dirAbs, baseAbs, out = []) {
  if (!existsSync(dirAbs) || !statSync(dirAbs).isDirectory()) return out;
  for (const entry of readdirSync(dirAbs, { withFileTypes: true })) {
    const abs = path.join(dirAbs, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === '__contract__' || entry.name === '__fixtures__') continue;
      walkWebSourceFiles(abs, baseAbs, out);
    } else if (entry.isFile()) {
      if (!/\.(ts|tsx)$/.test(entry.name)) continue;
      if (/\.(test|spec)\.(ts|tsx)$/.test(entry.name)) continue;
      if (entry.name === 'routeTree.gen.ts') continue;
      out.push(path.relative(baseAbs, abs).replaceAll(path.sep, '/'));
    }
  }
  return out.sort();
}

function hasIgnoreComment(rawLines, lineIdx) {
  if (IGNORE_COMMENT_RE.test(rawLines[lineIdx] ?? '')) return true;
  if (lineIdx > 0 && IGNORE_COMMENT_RE.test(rawLines[lineIdx - 1] ?? '')) return true;
  return false;
}

function isStandaloneCommentLine(line) {
  return /^\s*(?:\/\/|\{\s*\/\*|\*(?:\/|\s|$)|\/\*)/.test(line);
}

function reportCompiledPatternHits({
  compiled,
  rawLines,
  re,
  lineRe = re,
  allowLine,
  relPath,
  ruleName,
  hint,
  errors,
}) {
  if (!re.test(compiled)) return;
  let emitted = 0;
  let ignored = 0;
  for (let i = 0; i < rawLines.length; i += 1) {
    const line = rawLines[i];
    if (isStandaloneCommentLine(line) || IGNORE_COMMENT_RE.test(line)) continue;
    if (!lineRe.test(line)) continue;
    if (hasIgnoreComment(rawLines, i) || allowLine?.(line, relPath)) {
      ignored += 1;
    } else {
      errors.push(`${relPath}:${i + 1} [${ruleName}] ${hint}`);
      emitted += 1;
    }
  }
  if (emitted === 0 && ignored === 0) {
    errors.push(`${relPath}: [${ruleName}] ${hint}`);
  }
}

function discoverRoutePaths(webDir) {
  const routesDir = path.join(webDir, 'src', 'routes');
  if (!existsSync(routesDir)) return [];
  const routes = [];
  for (const entry of readdirSync(routesDir, { withFileTypes: true })) {
    if (!entry.isFile() || !entry.name.endsWith('.tsx')) continue;
    if (entry.name.startsWith('__') || entry.name.startsWith('-')) continue;
    if (/\.(test|spec)\.tsx$/.test(entry.name)) continue;
    const stem = entry.name.slice(0, -'.tsx'.length);
    if (stem === 'index') {
      routes.push('/');
    } else {
      routes.push(`/${stem.replaceAll('.', '/')}`);
    }
  }
  return routes.sort();
}

function parseFrontmatter(markdown) {
  const m = /^---\r?\n([\s\S]*?)\r?\n---/.exec(markdown);
  if (!m) return null;
  return Bun.YAML.parse(m[1]);
}

function extractDarkRootColors(indexCss) {
  const blockMatch = /:root,\s*\r?\n?\s*:root\[data-theme="dark"\]\s*\{([\s\S]*?)\r?\n  \}/.exec(
    indexCss,
  );
  if (!blockMatch) return null;
  const map = new Map();
  for (const match of blockMatch[1].matchAll(/--color-([a-z0-9-]+)\s*:\s*([^;]+);/g)) {
    map.set(match[1], match[2].trim());
  }
  return map;
}

function checkHarnessRouting(rootDir, errors) {
  const claudeMd = readIfFile(path.join(rootDir, 'CLAUDE.md'));
  if (claudeMd === null) {
    errors.push('CLAUDE.md is missing (must be 1-line @AGENTS.md shim).');
  } else if (claudeMd.trim() !== '@AGENTS.md') {
    errors.push(`CLAUDE.md must contain exactly "@AGENTS.md", found ${JSON.stringify(claudeMd.trim())}.`);
  }

  const agentsMd = readIfFile(path.join(rootDir, 'AGENTS.md'));
  if (agentsMd === null) {
    errors.push('AGENTS.md is missing.');
  } else {
    for (const token of ['web/PRODUCT.md', 'web/DESIGN.md', 'check:ui']) {
      if (!agentsMd.includes(token)) {
        errors.push(`AGENTS.md is missing required admin web reference "${token}".`);
      }
    }
  }

  const webUiRulePath = path.join(rootDir, '.claude/rules/web-ui.md');
  const webUiRule = readIfFile(webUiRulePath);
  if (webUiRule === null) {
    errors.push('.claude/rules/web-ui.md is missing.');
  } else {
    const ruleBytes = Buffer.byteLength(webUiRule, 'utf8');
    if (ruleBytes > MAX_CLAUDE_WEB_RULE_BYTES) {
      errors.push(
        `.claude/rules/web-ui.md is ${ruleBytes} bytes (max ${MAX_CLAUDE_WEB_RULE_BYTES} bytes).`,
      );
    }
    const fm = parseFrontmatter(webUiRule);
    const pathsField = fm?.paths;
    const hasWebGlob = Array.isArray(pathsField) && pathsField.includes('web/**');
    if (!hasWebGlob) {
      errors.push('.claude/rules/web-ui.md frontmatter must set `paths: ["web/**"]`.');
    }
    const body = webUiRule.replace(/^---\r?\n[\s\S]*?\r?\n---\r?\n?/, '');
    if (/(?:^|\s)@(?:import|AGENTS\.md|web\/)/m.test(body)) {
      errors.push(
        '.claude/rules/web-ui.md must not use @import/@AGENTS.md/@web/ syntax (breaks Claude lazy path scoping).',
      );
    }
  }

  if (existsSync(path.join(rootDir, 'web/AGENTS.md'))) {
    errors.push('web/AGENTS.md must not exist (avoid duplicating root AGENTS.md).');
  }
  if (existsSync(path.join(rootDir, '.agents/skills/cc-lb-admin-ui'))) {
    errors.push(
      '.agents/skills/cc-lb-admin-ui must not exist (duplicates root AGENTS.md and collides with impeccable).',
    );
  }
}

function checkDocsAndParity(rootDir, errors) {
  const webDir = path.join(rootDir, 'web');
  const routes = discoverRoutePaths(webDir);

  const productMd = readIfFile(path.join(webDir, 'PRODUCT.md'));
  if (productMd === null) {
    errors.push('web/PRODUCT.md is missing.');
  } else {
    if (!productMd.includes('<!-- impeccable:product-schema 1 -->')) {
      errors.push('web/PRODUCT.md must preserve `<!-- impeccable:product-schema 1 -->`.');
    }
    if (/\bAnthropic-compatible\b/i.test(productMd)) {
      errors.push('web/PRODUCT.md contains stale "Anthropic-compatible" framing.');
    }
    for (const route of routes) {
      if (!productMd.includes(`\`${route}\``)) {
        errors.push(`web/PRODUCT.md must list route \`${route}\`.`);
      }
    }
  }

  const designMd = readIfFile(path.join(webDir, 'DESIGN.md'));
  if (designMd === null) {
    errors.push('web/DESIGN.md is missing.');
  } else {
    const designBytes = Buffer.byteLength(designMd, 'utf8');
    if (designBytes > MAX_DESIGN_MD_BYTES) {
      errors.push(`web/DESIGN.md is ${designBytes} bytes (max ${MAX_DESIGN_MD_BYTES} bytes).`);
    }

    const indexCss = readIfFile(path.join(webDir, 'src/index.css'));
    if (indexCss === null) {
      errors.push('web/src/index.css is missing.');
    } else {
      const fm = parseFrontmatter(designMd);
      const cssColors = extractDarkRootColors(indexCss);
      if (!fm?.colors || typeof fm.colors !== 'object') {
        errors.push('web/DESIGN.md YAML frontmatter is missing `colors`.');
      } else if (!cssColors) {
        errors.push('Could not parse `:root[data-theme="dark"]` color tokens in web/src/index.css.');
      } else {
        for (const [key, expected] of Object.entries(fm.colors)) {
          const actual = cssColors.get(key);
          if (!actual) {
            errors.push(`web/DESIGN.md frontmatter color "${key}" missing in web/src/index.css.`);
          } else if (actual.toLowerCase() !== String(expected).trim().toLowerCase()) {
            errors.push(
              `web/DESIGN.md color "${key}" (${expected}) != web/src/index.css (${actual}).`,
            );
          }
        }
      }
    }

    for (const route of routes) {
      if (!designMd.includes(`\`${route}\``)) {
        errors.push(`web/DESIGN.md must document route contract for \`${route}\`.`);
      }
    }

    // Verify backticked repo/src paths resolve on disk (allow optional #symbol anchor).
    const seenPaths = new Set();
    for (const match of designMd.matchAll(/`((?:src|\.\.)\/[^`\s#]+)(?:#[^`\s]+)?`/g)) {
      const refPath = match[1].replace(/[.,:;)]+$/, '');
      if (seenPaths.has(refPath)) continue;
      seenPaths.add(refPath);
      const target = path.resolve(webDir, refPath);
      if (!existsSync(target)) {
        errors.push(`web/DESIGN.md references non-existent path \`${refPath}\`.`);
      }
    }
  }
}

function checkWebSourceStatic(rootDir, errors) {
  const webDir = path.join(rootDir, 'web');
  const srcRoot = path.join(webDir, 'src');
  const files = walkWebSourceFiles(srcRoot, webDir);
  const tsTranspiler = new Bun.Transpiler({ loader: 'ts' });
  const tsxTranspiler = new Bun.Transpiler({ loader: 'tsx' });

  for (const relPath of files) {
    const raw = readFileSync(path.join(webDir, relPath), 'utf8');
    const rawLines = raw.split(/\r?\n/);
    const isTsx = relPath.endsWith('.tsx');

    let compiled;
    try {
      compiled = (isTsx ? tsxTranspiler : tsTranspiler).transformSync(raw);
    } catch (err) {
      errors.push(`${relPath}: Bun.Transpiler failed (${err.message})`);
      continue;
    }

    for (const rule of BANNED_CLASS_RULES) {
      if (rule.allowFiles?.has(relPath)) continue;
      reportCompiledPatternHits({
        compiled,
        rawLines,
        re: rule.re,
        allowLine: rule.allowLine,
        relPath,
        ruleName: rule.name,
        hint: rule.hint,
        errors,
      });
    }

    if (!isTsx) continue;

    if (!ALLOW_SELECT_FILES.has(relPath)) {
      reportCompiledPatternHits({
        compiled,
        rawLines,
        re: /\bjsx[A-Za-z0-9_]*\(\s*["']select["']\s*,/,
        lineRe: /<select\b/,
        relPath,
        ruleName: 'banned-native-select',
        hint: 'Use <Select> from src/components/ui/Select.tsx.',
        errors,
      });
    }

    if (!ALLOW_H1_FILES.has(relPath)) {
      reportCompiledPatternHits({
        compiled,
        rawLines,
        re: /\bjsx[A-Za-z0-9_]*\(\s*["']h1["']\s*,/,
        lineRe: /<h1\b/,
        relPath,
        ruleName: 'banned-raw-h1',
        hint: 'Render page headings through <PageHeader> (src/components/ui/primitives.tsx).',
        errors,
      });
    }
  }
}

export function runWebUiChecks(rootDir = DEFAULT_ROOT) {
  const errors = [];
  checkHarnessRouting(rootDir, errors);
  checkDocsAndParity(rootDir, errors);
  checkWebSourceStatic(rootDir, errors);
  return { ok: errors.length === 0, errors };
}

if (import.meta.main) {
  const result = runWebUiChecks(DEFAULT_ROOT);
  if (!result.ok) {
    console.error(`FAIL check-web-ui (${result.errors.length} issue(s)):`);
    for (const err of result.errors) {
      console.error(`  - ${err}`);
    }
    process.exit(1);
  }
  console.log('PASS check-web-ui: harness routing, doc/token/route parity, and static UI guards.');
}
