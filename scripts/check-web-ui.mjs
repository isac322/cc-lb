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
const ALLOW_PAGE_SHELL_FILES = new Set(['src/components/ui/PageFrame.tsx']);
const ALLOW_PAGE_HEADER_FILES = new Set([
  'src/components/ui/PageFrame.tsx',
  'src/components/ui/EntityList.tsx',
  'src/components/ui/primitives.tsx',
]);
const ALLOW_TABS_TRAILING_FILES = new Set([
  'src/components/ui/PageFrame.tsx',
  'src/components/ui/Tabs.tsx',
]);
const ALLOW_DIALOG_PRIMITIVE_FILES = new Set([
  'src/components/ui/primitives.tsx',
  'src/components/CommandPalette.tsx',
  'src/components/layout/AppShell.tsx',
]);
const VALID_FRAME_KINDS = new Set(['document', 'console', 'split']);
const REQUIRED_INVARIANT_IDS = [
  'FR1',
  'FR2',
  'FR3',
  'FR4',
  'H1',
  'H2',
  'H3',
  'T1',
  'T2',
  'T3',
  'T4',
  'T5',
  'T6',
  'L1',
  'L2',
  'S1',
  'S2',
  'N1',
  'D1',
  'D2',
  'D3',
  'D4',
  'D5',
  'D6',
];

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
  {
    name: 'banned-interpolate-size',
    re: /\binterpolate-size\b/,
    hint: 'Do not animate height/intrinsic sizing with interpolate-size (Invariant D5).',
  },
  {
    name: 'banned-layout-transition',
    re: /\btransition-\[[^\]]*(?:height|max-h|width|top|bottom|left|right)[^\]]*\]/,
    hint: 'Animate only color, opacity, and transform; never layout geometry (Invariant D5).',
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

export function discoverRoutePaths(webDir) {
  const routesDir = path.join(webDir, 'src', 'routes');
  if (!existsSync(routesDir)) return [];
  const routes = [];
  const walk = (dirAbs, prefixSegments) => {
    for (const entry of readdirSync(dirAbs, { withFileTypes: true })) {
      if (entry.name.startsWith('__') || entry.name.startsWith('-')) continue;
      const abs = path.join(dirAbs, entry.name);
      if (entry.isDirectory()) {
        walk(abs, [...prefixSegments, entry.name]);
        continue;
      }
      if (!entry.isFile() || !/\.(?:ts|tsx)$/.test(entry.name)) continue;
      if (/\.(?:test|spec)\.(?:ts|tsx)$/.test(entry.name)) continue;
      const stem = entry.name.replace(/\.(?:ts|tsx)$/, '');
      const parts = [...prefixSegments, ...stem.split('.')].filter(Boolean);
      const last = parts[parts.length - 1];
      if (parts.length === 1 && (last === 'index' || last === 'route')) {
        routes.push('/');
      } else if (last === 'index' || last === 'route') {
        routes.push(`/${parts.slice(0, -1).join('/')}`);
      } else {
        routes.push(`/${parts.join('/')}`);
      }
    }
  };
  walk(routesDir, []);
  return Array.from(new Set(routes)).sort();
}

/**
 * Inspect top-level property keys (and object spreads) inside compiled
 * `jsx*(Component, { ... })` calls so TypeScript generics, nested JSX props,
 * and comments cannot fool or bypass prop checks. Retain spans so callers can
 * inspect layout attributes separately from child elements.
 */
function findTopLevelJsxProps(compiled, componentNames) {
  const hits = [];
  const callRe = new RegExp(
    `\\bjsx[A-Za-z0-9_]*\\(\\s*(${componentNames.join('|')})\\s*,\\s*`,
    'g',
  );
  for (const m of compiled.matchAll(callRe)) {
    const component = m[1];
    let i = (m.index ?? 0) + m[0].length;
    if (compiled[i] !== '{') {
      // e.g. `jsx(DocumentFrame, props)` or `Object.assign(...)` -> spread/dynamic props
      hits.push({ component, hasSpread: true, keys: new Set() });
      continue;
    }
    const attributesStart = ++i;
    let childrenStart;
    let depth = 1;
    let inStr = null;
    let escaped = false;
    let expectKey = true;
    let hasSpread = false;
    const keys = new Set();
    while (i < compiled.length && depth > 0) {
      const ch = compiled[i];
      if (inStr) {
        if (escaped) {
          escaped = false;
        } else if (ch === '\\') {
          escaped = true;
        } else if (ch === inStr) {
          inStr = null;
        }
        i += 1;
        continue;
      }
      if (ch === '"' || ch === "'" || ch === '`') {
        if (depth === 1 && expectKey) {
          const end = compiled.indexOf(ch, i + 1);
          if (end > i) {
            const key = compiled.slice(i + 1, end);
            keys.add(key);
            if (key === 'children') childrenStart = i;
            expectKey = false;
            i = end + 1;
            continue;
          }
        }
        inStr = ch;
        i += 1;
        continue;
      }
      if (ch === '{' || ch === '(' || ch === '[') {
        depth += 1;
        i += 1;
        continue;
      }
      if (ch === '}' || ch === ')' || ch === ']') {
        depth -= 1;
        i += 1;
        continue;
      }
      if (depth === 1) {
        if (ch === ',') {
          expectKey = true;
          i += 1;
          continue;
        }
        if (expectKey && compiled.startsWith('...', i)) {
          hasSpread = true;
          expectKey = false;
          i += 3;
          continue;
        }
        if (expectKey && /[A-Za-z_$]/.test(ch)) {
          const keyMatch = /^[A-Za-z_$][A-Za-z0-9_$-]*/.exec(compiled.slice(i));
          if (keyMatch) {
            const key = keyMatch[0];
            keys.add(key);
            if (key === 'children') childrenStart = i;
            expectKey = false;
            i += keyMatch[0].length;
            continue;
          }
        }
      }
      i += 1;
    }
    hits.push({ component, hasSpread, keys, attributesStart, childrenStart, end: i - 1 });
  }
  return hits;
}

function checkSharedDialogs(compiled, relPath, errors) {
  if (compiled.includes('-translate-y-1/2')) {
    errors.push(
      `${relPath} [dialog-no-center-translate] Center dialogs with DialogViewport flex layout, not -translate-y-1/2. Invariant D2.`,
    );
  }

  const hasSlot = (source, slot) =>
    new RegExp(`["']data-slot["']:\\s*["']${slot}["']`).test(source);
  const attributes = (source, hit) =>
    source.slice(hit.attributesStart, hit.childrenStart ?? hit.end);

  const dialogs = compiled.split(/^(?:export )?function /m);
  for (const name of ['Modal', 'ConfirmDialog']) {
    const implementation = dialogs.find((source) => source.startsWith(`${name}(`)) ?? '';
    const viewport = findTopLevelJsxProps(implementation, ['DialogViewport']).find((hit) => {
      const props = attributes(implementation, hit);
      const tokens = new Set(props.split(/[\s"'(),]+/));
      return (
        hasSlot(props, 'dialog-viewport') &&
        ['fixed', 'inset-0', 'flex', 'items-center', 'justify-center'].every((token) =>
          tokens.has(token),
        )
      );
    });
    const viewportChildren =
      viewport?.childrenStart !== undefined
        ? implementation.slice(viewport.childrenStart, viewport.end)
        : '';
    const content = findTopLevelJsxProps(viewportChildren, ['DialogContent'])[0];
    if (!content) {
      errors.push(
        `${relPath} [dialog-viewport-required] ${name} must wrap DialogContent in a fixed, flex-centered DialogViewport with data-slot="dialog-viewport". Invariant D2.`,
      );
      continue;
    }

    const contentProps = attributes(viewportChildren, content);
    const contentChildren =
      content.childrenStart !== undefined
        ? viewportChildren.slice(content.childrenStart, content.end)
        : '';
    if (
      !contentProps.includes('grid-rows-[auto_minmax(0,1fr)_auto]') ||
      !['dialog-header', 'dialog-body', 'dialog-footer'].every((slot) =>
        hasSlot(contentChildren, slot),
      )
    ) {
      errors.push(
        `${relPath} [dialog-slots-required] ${name} needs the pinned dialog header, body, and footer slots inside its DialogContent grid. Invariant D3.`,
      );
    }
  }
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

      // FR2: Every route file must declare its frame kind in DESIGN.md `frames:` frontmatter.
      if (!fm?.frames || typeof fm.frames !== 'object') {
        errors.push(
          'web/DESIGN.md YAML frontmatter is missing `frames` route-to-frame map (Invariant FR2).',
        );
      } else {
        const frameMap = fm.frames;
        const routeSet = new Set(routes);
        for (const route of routes) {
          const kind = frameMap[route];
          if (typeof kind !== 'string' || !VALID_FRAME_KINDS.has(kind)) {
            errors.push(
              `web/DESIGN.md frontmatter \`frames\` must declare \`${route}\` as document | console | split (got ${JSON.stringify(kind)}). Invariant FR2.`,
            );
          }
        }
        for (const declared of Object.keys(frameMap)) {
          if (!routeSet.has(declared)) {
            errors.push(
              `web/DESIGN.md frontmatter \`frames\` declares unknown route \`${declared}\` with no matching file under web/src/routes/. Invariant FR2.`,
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

    for (const id of REQUIRED_INVARIANT_IDS) {
      if (!new RegExp(`\\b${id}\\b`).test(designMd)) {
        errors.push(`web/DESIGN.md must document layout invariant \`${id}\`.`);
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
        hint: 'Render page headings through a PageFrame (DocumentFrame/ConsoleFrame) or EntityList. Invariant H1.',
        errors,
      });
    }

    // FR1 / S1: Page-shell tokens and legacy PageContainer/FullPage are banned outside PageFrame.tsx.
    if (!ALLOW_PAGE_SHELL_FILES.has(relPath)) {
      reportCompiledPatternHits({
        compiled,
        rawLines,
        re: /(?:^|[\s"'`:])(?:h-shell|max-w-\[90rem\]|max-w-\[120rem\])(?=[\s"'`]|$)/,
        relPath,
        ruleName: 'no-page-shell-bypass',
        hint: 'Page width and h-shell belong to DocumentFrame, ConsoleFrame, or SplitFrame (src/components/ui/PageFrame.tsx). Invariant FR1/S1.',
        errors,
      });
      reportCompiledPatternHits({
        compiled,
        rawLines,
        re: /\bjsx[A-Za-z0-9_]*\(\s*(?:PageContainer|FullPage)\b/,
        lineRe: /<(?:PageContainer|FullPage)\b/,
        relPath,
        ruleName: 'banned-legacy-frame',
        hint: 'PageContainer and FullPage are removed; use DocumentFrame or ConsoleFrame (src/components/ui/PageFrame.tsx). Invariant FR1.',
        errors,
      });
    }

    // FR1 / H3: Closed frames forbid top-level className, style, and JSX spread props
    // (parsed on compiled JSX so `<DocumentFrame<T>>` generics and nested props are handled accurately).
    for (const hit of findTopLevelJsxProps(compiled, [
      'DocumentFrame',
      'ConsoleFrame',
      'SplitFrame',
    ])) {
      if (hit.hasSpread || hit.keys.has('className') || hit.keys.has('style')) {
        const lineIdx = rawLines.findIndex(
          (l) => !isStandaloneCommentLine(l) && l.includes(`<${hit.component}`),
        );
        const loc = lineIdx >= 0 ? `${relPath}:${lineIdx + 1}` : relPath;
        errors.push(
          `${loc} [frame-closed-props] <${hit.component}> does not accept className, style, or spread props; page geometry is owned by PageFrame.tsx. Invariant FR1.`,
        );
      }
    }

    // H1 / H2: Only PageFrame and EntityList may render <PageHeader> (prevents in-flow div wrappers).
    if (!ALLOW_PAGE_HEADER_FILES.has(relPath)) {
      reportCompiledPatternHits({
        compiled,
        rawLines,
        re: /\bjsx[A-Za-z0-9_]*\(\s*PageHeader\b/,
        lineRe: /<PageHeader\b/,
        relPath,
        ruleName: 'pageheader-owner',
        hint: 'Do not render or wrap <PageHeader> directly; pass `title` to DocumentFrame or ConsoleFrame. Invariant H1/H2.',
        errors,
      });
    }

    // T1 / T6 / L1: Page-level Tabs `trailing` slot is owned exclusively by PageFrame.tsx
    // (parsed on compiled JSX so nested self-closing elements inside `items` never hide `trailing`).
    if (!ALLOW_TABS_TRAILING_FILES.has(relPath)) {
      for (const hit of findTopLevelJsxProps(compiled, ['Tabs'])) {
        if (hit.keys.has('trailing') || hit.hasSpread) {
          const lineIdx = rawLines.findIndex(
            (l) => !isStandaloneCommentLine(l) && l.includes('<Tabs'),
          );
          const loc = lineIdx >= 0 ? `${relPath}:${lineIdx + 1}` : relPath;
          errors.push(
            `${loc} [page-tabs-trailing-owner] In-content <Tabs> must not pass \`trailing\` or unresolved prop spreads; page-level tabs with a cross-route link must use DocumentFrame \`tabs.trailingLink\`. Invariant T1/T6/L1.`,
          );
        }
      }
    }

    // D1: Only the shared primitives and named shell exceptions may render SDK dialog content.
    if (!ALLOW_DIALOG_PRIMITIVE_FILES.has(relPath)) {
      reportCompiledPatternHits({
        compiled,
        rawLines,
        re: /\bjsx[A-Za-z0-9_]*\(\s*(?:[\w$]+\.)?(?:Dialog|AlertDialog|Drawer)Content\s*,/,
        lineRe: /<(?:[\w$]+\.)?(?:Dialog|AlertDialog|Drawer)Content\b/,
        relPath,
        ruleName: 'dialog-primitive-owner',
        hint: 'Use <Modal>, <ConfirmDialog>, or <Drawer> from src/components/ui/primitives.tsx. Invariant D1.',
        errors,
      });
    }

    if (relPath === 'src/components/ui/primitives.tsx') {
      checkSharedDialogs(compiled, relPath, errors);
    }

    // D1 / D4: Connect wizard files must rely on Modal layout="wizard" rather than ad-hoc min-h-[Nrem] hacks.
    if (relPath.startsWith('src/components/upstreams/connect/')) {
      reportCompiledPatternHits({
        compiled,
        rawLines,
        re: /\bmin-h-\[\d+rem\]/,
        relPath,
        ruleName: 'wizard-no-adhoc-min-height',
        hint: 'Use <Modal layout="wizard" size="lg"> with <WizardBody> instead of ad-hoc min-h-[Nrem] wrappers. Invariant D1/D4.',
        errors,
      });
    }

    // L2: Prevent height overrides on SECTION_LINK_CLASS across single- or multi-line
    // class expressions without false-flagging child icons on the same JSX line.
    const sectionLinkHeightRe =
      /(?:\b(?:cx|clsx)\([^)]*(?:\bSECTION_LINK_CLASS\b[^)]*\b(?:h|min-h|max-h)-|\b(?:h|min-h|max-h)-[^)]*\bSECTION_LINK_CLASS\b)|`[^`]*(?:\$\{\s*SECTION_LINK_CLASS\s*\}[^`]*\b(?:h|min-h|max-h)-|\b(?:h|min-h|max-h)-[^`]*\$\{\s*SECTION_LINK_CLASS\s*\})[^`]*`)/;
    if (sectionLinkHeightRe.test(compiled)) {
      const lineIdx = rawLines.findIndex(
        (l, idx) =>
          !isStandaloneCommentLine(l) &&
          !hasIgnoreComment(rawLines, idx) &&
          l.includes('SECTION_LINK_CLASS'),
      );
      const loc = lineIdx >= 0 ? `${relPath}:${lineIdx + 1}` : relPath;
      errors.push(
        `${loc} [section-link-no-height] Do not override height on SECTION_LINK_CLASS (collides with max-md:min-h-11); tab bar links use DocumentFrame \`tabs.trailingLink\`. Invariant L2.`,
      );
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
