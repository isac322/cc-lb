import { afterEach, describe, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { runWebUiChecks } from './check-web-ui.mjs';

const tempDirs = [];

const dialogImports = 'import { Dialog, DialogViewport, DialogContent } from "@ui-sdk/react/dialog";';

function sharedDialogFixture(name) {
  return `
export function ${name}() {
  return (
    <Dialog>
      <DialogViewport data-slot="dialog-viewport" className="fixed inset-0 flex items-center justify-center">
        <DialogContent className="grid grid-rows-[auto_minmax(0,1fr)_auto]">
          <div data-slot="dialog-header" />
          <div data-slot="dialog-body" />
          <div data-slot="dialog-footer" />
        </DialogContent>
      </DialogViewport>
    </Dialog>
  );
}
`;
}

const validDialogs =
  dialogImports + sharedDialogFixture('Modal') + sharedDialogFixture('ConfirmDialog');

function createValidRepoFixture() {
  const root = mkdtempSync(path.join(tmpdir(), 'cc-lb-web-ui-test-'));
  tempDirs.push(root);

  const write = (rel, content) => {
    const abs = path.join(root, rel);
    mkdirSync(path.dirname(abs), { recursive: true });
    writeFileSync(abs, content, 'utf8');
  };

  write('CLAUDE.md', '@AGENTS.md\n');
  write(
    'AGENTS.md',
    'Read `web/PRODUCT.md` and `web/DESIGN.md`. Run `cd web && bun run check:ui`.\n',
  );
  write(
    '.claude/rules/web-ui.md',
    '---\npaths:\n  - "web/**"\n---\n\nRead `web/PRODUCT.md` and `web/DESIGN.md`.\n',
  );
  write(
    'web/PRODUCT.md',
    '# Product\n<!-- impeccable:product-schema 1 -->\nRoutes: `/`, `/connect`\n',
  );
  write(
    'web/DESIGN.md',
    [
      '---',
      'name: cc-lb Admin Web',
      'colors:',
      '  bg: "#161719"',
      'frames:',
      '  /: document',
      '  /connect: document',
      '---',
      '',
      '# Design',
      'Invariants: FR1 FR2 FR3 FR4 H1 H2 H3 T1 T2 T3 T4 T5 T6 L1 L2 S1 S2 N1 D1 D2 D3 D4 D5 D6.',
      'See `src/components/ui/Select.tsx` for `/` and `/connect`.',
      '',
    ].join('\n'),
  );
  write(
    'web/src/index.css',
    '@layer base {\n  :root,\n  :root[data-theme="dark"] {\n    --color-bg: #161719;\n  }\n}\n',
  );
  write('web/src/routes/index.tsx', 'export const Route = {};\n');
  write('web/src/routes/connect.tsx', 'export const Route = {};\n');
  write(
    'web/src/components/ui/Select.tsx',
    'export function Select() { return <select />; }\n',
  );
  write(
    'web/src/components/Example.tsx',
    'import { Select } from "./ui/Select";\nexport function Example() { return <Select />; }\n',
  );

  return { root, write };
}

afterEach(() => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop();
    if (dir) rmSync(dir, { recursive: true, force: true });
  }
});

describe('check-web-ui', () => {
  test('passes on valid harness routing, doc/token/route parity, and Select component usage', () => {
    const { root } = createValidRepoFixture();
    const res = runWebUiChecks(root);
    expect(res.ok).toBe(true);
    expect(res.errors).toEqual([]);
  });

  test('catches tampered CLAUDE.md, @import in web-ui rule, and duplicate web/AGENTS.md', () => {
    const { root, write } = createValidRepoFixture();
    write('CLAUDE.md', '# extra prose\n@AGENTS.md\n');
    write(
      '.claude/rules/web-ui.md',
      '---\npaths:\n  - "web/**"\n---\n@AGENTS.md\n',
    );
    write('web/AGENTS.md', 'duplicate\n');

    const res = runWebUiChecks(root);
    expect(res.ok).toBe(false);
    expect(res.errors.some((e) => e.includes('CLAUDE.md'))).toBe(true);
    expect(res.errors.some((e) => e.includes('@import/@AGENTS.md'))).toBe(true);
    expect(res.errors.some((e) => e.includes('web/AGENTS.md'))).toBe(true);
  });

  test('catches color drift, dead src/ doc paths, stale scope, and missing route docs', () => {
    const { root, write } = createValidRepoFixture();
    write(
      'web/DESIGN.md',
      [
        '---',
        'colors:',
        '  bg: "#000000"',
        '---',
        'Broken `src/does-not-exist.tsx` for `/` only.',
      ].join('\n'),
    );
    write(
      'web/PRODUCT.md',
      '# Product\n<!-- impeccable:product-schema 1 -->\nAnthropic-compatible proxy. Routes: `/`.\n',
    );

    const res = runWebUiChecks(root);
    expect(res.ok).toBe(false);
    expect(res.errors.some((e) => e.includes('color "bg"'))).toBe(true);
    expect(res.errors.some((e) => e.includes('non-existent path'))).toBe(true);
    expect(res.errors.some((e) => e.includes('Anthropic-compatible'))).toBe(true);
    expect(res.errors.some((e) => e.includes('`/connect`'))).toBe(true);
    expect(res.errors.some((e) => e.includes('missing `frames`'))).toBe(true);
  });

  test('catches undeclared new routes, page-shell bypasses, closed-frame overrides, PageHeader wrappers, and Tabs trailing misuse', () => {
    const { root, write } = createValidRepoFixture();
    // Adding brand-new flat, .ts, and nested/route.tsx routes without declaring them in DESIGN.md `frames:` must fail FR2.
    write('web/src/routes/billing.ts', 'export const Route = {};\n');
    write('web/src/routes/admin/route.tsx', 'export const Route = {};\n');
    // Standalone max-w-[90rem] without h-shell must be caught.
    write(
      'web/src/components/WidthBypass.tsx',
      'export function WidthBypass() { return <div className="max-w-[90rem] mx-auto" />; }\n',
    );
    // Generic DocumentFrame<Tab> with spread + Tabs with nested self-closing item before trailing must be caught.
    write(
      'web/src/components/Drift.tsx',
      [
        'export function Drift(extra: Record<string, unknown>) {',
        '  return (',
        '    <DocumentFrame<string> title="X" {...extra}>',
        '      <PageHeader title="Wrapped" />',
        '      <Tabs value="a" items={[{ value: "a", label: "A", trailing: <Dot /> }]} trailing={<a href="/x">X</a>} />',
        '      <a className={cx(\n        "md:h-9",\n        SECTION_LINK_CLASS,\n      )}>Link</a>',
        '    </DocumentFrame>',
        '  );',
        '}',
      ].join('\n'),
    );

    const res = runWebUiChecks(root);
    expect(res.ok).toBe(false);
    expect(res.errors.some((e) => e.includes('`/billing`') && e.includes('FR2'))).toBe(true);
    expect(res.errors.some((e) => e.includes('`/admin`') && e.includes('FR2'))).toBe(true);
    expect(res.errors.some((e) => e.includes('WidthBypass.tsx') && e.includes('no-page-shell-bypass'))).toBe(true);
    expect(res.errors.some((e) => e.includes('Drift.tsx') && e.includes('frame-closed-props'))).toBe(true);
    expect(res.errors.some((e) => e.includes('Drift.tsx') && e.includes('pageheader-owner'))).toBe(true);
    expect(res.errors.some((e) => e.includes('Drift.tsx') && e.includes('page-tabs-trailing-owner'))).toBe(true);
    expect(res.errors.some((e) => e.includes('Drift.tsx') && e.includes('section-link-no-height'))).toBe(true);
  });

  test('catches banned TSX/class anti-patterns, ignores apostrophes/comments, and honors JSX ui-check-ignore', () => {
    const { root, write } = createValidRepoFixture();
    write(
      'web/src/components/CleanAfterApostrophe.tsx',
      [
        'export function CleanAfterApostrophe() {',
        '  const rx = /^([\'"])([\\s\\S]*)\\1$/;',
        '  return (',
        '    <div data-rx={String(rx)}>',
        "      <p>What you'll see shouldn't desync</p>",
        '      {/* text-red-500 font-bold inside JSX comment must not fail */}',
        '      {/* text-red-500',
        '         multiline comment after apostrophe */}',
        '    </div>',
        '  );',
        '}',
      ].join('\n'),
    );
    write(
      'web/src/components/Bad.tsx',
      [
        '// font-bold in a comment must not fail',
        'export function Bad() {',
        '  return (',
        '    <div>',
        '      <h1 className="font-bold text-[11px] text-red-500">Bad</h1>',
        '      <select className="disabled:opacity-50 focus:ring-2" />',
        '      {/* ui-check-ignore: intentional visual test */}',
        '      <span className="text-2xs">Ignored</span>',
        '    </div>',
        '  );',
        '}',
      ].join('\n'),
    );

    const res = runWebUiChecks(root);
    expect(res.ok).toBe(false);
    expect(res.errors.some((e) => e.includes('CleanAfterApostrophe.tsx'))).toBe(false);
    expect(res.errors.some((e) => e.includes('[banned-raw-h1]'))).toBe(true);
    expect(res.errors.some((e) => e.includes('[banned-heavy-weight]'))).toBe(true);
    expect(res.errors.some((e) => e.includes('[banned-text-11px]'))).toBe(true);
    expect(res.errors.some((e) => e.includes('[banned-raw-palette]'))).toBe(true);
    expect(res.errors.some((e) => e.includes('[banned-native-select]'))).toBe(true);
    expect(res.errors.some((e) => e.includes('[banned-disabled-opacity]'))).toBe(true);
    expect(res.errors.some((e) => e.includes('[banned-focus-ring]'))).toBe(true);
    expect(res.errors.some((e) => e.includes('[banned-text-2xs]'))).toBe(false);
    expect(res.errors.some((e) => e.includes('Bad.tsx:1 '))).toBe(false);
  });

  test('allows a raw h1 only in the shell page heading', () => {
    const { root, write } = createValidRepoFixture();
    const heading = 'export function Heading() { return <h1>Logs</h1>; }\n';
    for (const file of ['layout/PageHeading', 'layout/TopBar', 'AuthRequiredGate']) {
      write(`web/src/components/${file}.tsx`, heading);
    }

    const errors = runWebUiChecks(root).errors.filter((e) => e.includes('[banned-raw-h1]'));
    expect(errors).toHaveLength(2);
    expect(errors.some((e) => e.includes('PageHeading.tsx'))).toBe(false);
  });

  test('catches hex literals and raw white/black classes while allowing danger-solid text-white in primitives.tsx', () => {
    const { root, write } = createValidRepoFixture();
    write(
      'web/src/components/ui/primitives.tsx',
      [
        validDialogs,
        'export function DangerButton() {',
        '  return <button className="bg-danger-solid border border-danger-solid text-white">Delete</button>;',
        '}',
      ].join('\n'),
    );
    write(
      'web/src/components/HexViolation.tsx',
      [
        '// #fff and text-white inside comments must not fail',
        'export function HexViolation() {',
        '  return (',
        '    <div className="text-[#fff] text-white" style={{ color: "#123456" }}>',
        '      {/* ui-check-ignore: explicit fixture override */}',
        '      <span className="bg-[#000]" />',
        '    </div>',
        '  );',
        '}',
      ].join('\n'),
    );

    const res = runWebUiChecks(root);
    expect(res.ok).toBe(false);
    expect(res.errors.some((e) => e.startsWith('src/components/ui/primitives.tsx'))).toBe(false);
    expect(res.errors.some((e) => e.includes('HexViolation.tsx:4 [banned-hex-color]'))).toBe(true);
    expect(res.errors.some((e) => e.includes('HexViolation.tsx:4 [banned-raw-white-black]'))).toBe(
      true,
    );
    expect(res.errors.some((e) => e.includes('HexViolation.tsx:6'))).toBe(false);

    write(
      'web/src/components/ui/primitives.tsx',
      [
        validDialogs,
        'export function DangerButton() {',
        '  return <button className="bg-danger-solid text-white bg-white">Bad</button>;',
        '}',
      ].join('\n'),
    );
    const resPrimitivesBad = runWebUiChecks(root);
    expect(resPrimitivesBad.ok).toBe(false);
    expect(
      resPrimitivesBad.errors.some((e) => e.includes('primitives.tsx:') && e.includes('[banned-raw-white-black]')),
    ).toBe(true);
  });

  test('rejects direct SDK dialog content outside its owners and preserves wizard sizing and animation rules', () => {
    const { root, write } = createValidRepoFixture();
    write(
      'web/src/components/CustomDialog.tsx',
      `${dialogImports}
export function CustomDialog() {
  return <DialogContent className="transition-[height] interpolate-size" />;
}
`,
    );
    write(
      'web/src/components/CustomAlert.tsx',
      `import { AlertDialogContent } from "@ui-sdk/react/alert-dialog";
export function CustomAlert() { return <AlertDialogContent />; }
`,
    );
    write(
      'web/src/components/CustomDrawer.tsx',
      `import { DrawerContent } from "@ui-sdk/react/drawer";
export function CustomDrawer() { return <DrawerContent />; }
`,
    );
    write(
      'web/src/components/CommandPalette.tsx',
      `${dialogImports}
export function CommandPalette() { return <DialogContent />; }
`,
    );
    write(
      'web/src/components/upstreams/connect/BadWizard.tsx',
      'export function BadWizard() { return <div className="min-h-[24rem]" />; }\n',
    );

    const res = runWebUiChecks(root);
    expect(res.ok).toBe(false);
    const ownershipErrors = res.errors.filter((e) => e.includes('[dialog-primitive-owner]'));
    expect(ownershipErrors).toHaveLength(3);
    expect(ownershipErrors.some((e) => e.includes('CustomDialog.tsx'))).toBe(true);
    expect(ownershipErrors.some((e) => e.includes('CustomAlert.tsx'))).toBe(true);
    expect(ownershipErrors.some((e) => e.includes('CustomDrawer.tsx'))).toBe(true);
    expect(res.errors.some((e) => e.includes('[banned-interpolate-size]'))).toBe(true);
    expect(res.errors.some((e) => e.includes('[banned-layout-transition]'))).toBe(true);
    expect(res.errors.some((e) => e.includes('[wizard-no-adhoc-min-height]'))).toBe(true);
  });

  test('requires each shared dialog to center SDK content inside its viewport', () => {
    const { root, write } = createValidRepoFixture();
    write(
      'web/src/components/ui/primitives.tsx',
      dialogImports +
        sharedDialogFixture('Modal') +
        `
export function ConfirmDialog() {
  return (
    <Dialog>
      <DialogViewport data-slot="dialog-viewport" className="fixed inset-0 flex items-center justify-center" />
      <DialogContent className="-translate-y-1/2" />
    </Dialog>
  );
}
`,
    );

    const { errors } = runWebUiChecks(root);
    expect(errors.filter((e) => e.includes('[dialog-viewport-required]'))).toEqual([
      expect.stringContaining('ConfirmDialog'),
    ]);
    expect(errors.some((e) => e.includes('[dialog-no-center-translate]'))).toBe(true);
  });

  test('rejects a shared dialog viewport that loses flex centering', () => {
    const { root, write } = createValidRepoFixture();
    write(
      'web/src/components/ui/primitives.tsx',
      validDialogs.replace('items-center justify-center', 'items-center'),
    );

    const { errors } = runWebUiChecks(root);
    expect(errors.filter((e) => e.includes('[dialog-viewport-required]'))).toEqual([
      expect.stringContaining('Modal'),
    ]);
  });

  test('requires pinned grid slots within each shared dialog content', () => {
    const { root, write } = createValidRepoFixture();
    write(
      'web/src/components/ui/primitives.tsx',
      dialogImports +
        sharedDialogFixture('Modal').replace(
          '<div data-slot="dialog-footer" />',
          '{/* <div data-slot="dialog-footer" /> */}',
        ) +
        sharedDialogFixture('ConfirmDialog'),
    );

    const { errors } = runWebUiChecks(root);
    expect(errors.filter((e) => e.includes('[dialog-slots-required]'))).toEqual([
      expect.stringContaining('Modal'),
    ]);
    expect(errors.some((e) => e.includes('[dialog-viewport-required]'))).toBe(false);
  });
});
