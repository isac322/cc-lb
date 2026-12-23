// The connect dialog's API-key path against the real lib/api.ts transport:
// `fetch` is the only stub, so wire parsing (nested §5 codes, flat
// `invalid_input`), `meta.inlineError` and the shared Query/MutationCache toast
// rules run for real. QA ids are named in each test.

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, cleanup, render, screen, within } from '@testing-library/react';
import type { UserEvent } from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';

vi.mock('sonner', () => ({
  toast: { error: vi.fn(), success: vi.fn() },
}));

vi.mock('@tanstack/react-router', () => ({
  Link: ({
    to,
    hash,
    children,
    ...rest
  }: {
    to: string;
    hash?: string;
    children: import('react').ReactNode;
    [key: string]: unknown;
  }) => (
    <a href={`${to}${hash ? `#${hash}` : ''}`} {...rest}>
      {children}
    </a>
  ),
}));

import { toast } from 'sonner';
import type {
  AnthropicWorkspace,
  ApiKeyAccess,
  ApiKeyClass,
  ApiKeyOrgCapability,
  ApiKeyType,
  ApiKeyWorkspace,
  PreflightWireResponse,
  RemediationCode,
  Upstream,
} from '../../../lib/api';
import { queryClient } from '../../../lib/queryClient';
import {
  createSdkTestAgent,
  createSdkUser,
  focusSdk,
} from '../../../lib/test-utils/ui-sdk';
import { STALE_EDITOR_MESSAGE } from '../staleRevision';
import { KEY_CHARACTERS_REASON } from './parseApiKeyPaste';
import {
  UpstreamConnectDialog,
  type UpstreamConnectTarget,
} from './UpstreamConnectDialog';

// ─── fetch stub ──────────────────────────────────────────────────────────────

interface Call {
  method: string;
  path: string;
  body: unknown;
  headers: Headers;
}
interface Reply {
  status: number;
  body: unknown;
}
let user: UserEvent;
let calls: Call[] = [];
let route: (call: Call) => Reply | Promise<Reply>;

const PREFLIGHT = '/admin/v1/upstreams/preflight';
const UPSTREAMS = '/admin/v1/upstreams';

function keyWriteCalls(): Call[] {
  return calls.filter(
    (call) => call.method === 'PUT' && call.path.endsWith('/api-key'),
  );
}

function preflightCalls(): Call[] {
  return calls.filter((c) => c.method === 'POST' && c.path === PREFLIGHT);
}

/** Whether a preflight asked about a specific workspace. */
function carriesWorkspace(call: Call): boolean {
  const { body } = call;
  return Boolean(body && typeof body === 'object' && 'workspace_id' in body);
}

beforeEach(() => {
  user = createSdkUser();
  calls = [];
  route = (call) => ({
    status: 404,
    body: { error: 'unexpected', message: `${call.method} ${call.path}` },
  });
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const call: Call = {
        method: init?.method ?? 'GET',
        path: String(input),
        body: typeof init?.body === 'string' ? JSON.parse(init.body) : null,
        headers: new Headers(init?.headers),
      };
      calls.push(call);
      const reply = await route(call);
      return new Response(JSON.stringify(reply.body), {
        status: reply.status,
        headers: { 'content-type': 'application/json' },
      });
    }),
  );
});

afterEach(() => {
  cleanup();
  queryClient.clear();
  vi.unstubAllGlobals();
  vi.mocked(toast.error).mockReset();
  vi.mocked(toast.success).mockReset();
});

// ─── wire fixtures (plan §7 envelope) ────────────────────────────────────────

const BOUND_ID = 'wrkspc_01BoundWorkspaceZZ9q';
const PROD: AnthropicWorkspace = {
  id: 'wrkspc_01ProductionWorkspace4f2a',
  name: 'Production',
};

function wire(p: {
  verdict: PreflightWireResponse['verdict'];
  keyClass?: ApiKeyClass;
  workspace?: ApiKeyWorkspace;
  keyType?: ApiKeyType | null;
  inference?: PreflightWireResponse['capabilities']['inference'];
  workspaceList?: ApiKeyOrgCapability;
  usageReport?: ApiKeyOrgCapability;
  items?: AnthropicWorkspace[];
  remediation?: RemediationCode[];
}): PreflightWireResponse {
  const workspaceList = p.workspaceList ?? 'not_applicable';
  return {
    verdict: p.verdict,
    key_hint: 'sk-ant-api03-...AbCd',
    classification: {
      key_class: p.keyClass ?? 'unknown',
      needs_workspace: p.verdict === 'needs_workspace',
      workspace: p.workspace ?? { mode: 'required' },
      key_type: p.keyType ?? null,
    },
    workspaces: {
      state: workspaceList,
      items: workspaceList === 'ok' ? (p.items ?? [PROD]) : [],
    },
    capabilities: {
      inference: p.inference ?? 'ok',
      workspace_list: workspaceList,
      usage_report: p.usageReport ?? 'not_applicable',
      api_key_resolution: 'not_applicable',
    },
    remediation: (p.remediation ?? []).map((code) => ({ code })),
    checked_at: 1_790_000_000,
  };
}

const BOUND = wire({
  verdict: 'ok',
  keyClass: 'workspace_bound',
  workspace: { mode: 'bound', id: BOUND_ID },
  remediation: ['key_workspace_scoped_usage_unavailable'],
});
const ORG_LIST = wire({
  verdict: 'needs_workspace',
  keyClass: 'org_scoped',
  workspaceList: 'ok',
  remediation: ['workspace_required'],
});
const ORG_DENIED = wire({
  verdict: 'needs_workspace',
  keyClass: 'org_scoped',
  workspaceList: 'denied',
  remediation: ['workspace_required', 'workspace_list_denied'],
});
const ORG_SELECTED = wire({
  verdict: 'ok',
  keyClass: 'org_scoped',
  keyType: 'service_account',
  workspace: { mode: 'selected', id: PROD.id, name: PROD.name },
  workspaceList: 'ok',
  usageReport: 'ok',
});
const CUSTOM_OK = wire({
  verdict: 'ok',
  workspace: { mode: 'bound' },
  remediation: ['non_anthropic_base_url'],
});
const UNREACHABLE = wire({
  verdict: 'unreachable',
  inference: 'unverified',
  remediation: ['probe_unreachable'],
});
const FORBIDDEN = wire({
  verdict: 'rejected',
  inference: 'denied',
  remediation: ['key_forbidden'],
});
function rejected(code: RemediationCode): PreflightWireResponse {
  return wire({
    verdict: 'rejected',
    inference: 'denied',
    remediation: [code],
  });
}

function upstream(overrides: Partial<Upstream> = {}): Upstream {
  return {
    id: 'up-api-1',
    name: 'prod-key',
    kind: 'anthropic_api_key',
    enabled: true,
    base_url: null,
    api_key_access: null,
    warmup_enabled: false,
    warmup_dialect_plugin: null,
    spec_revision: 7,
    status: {
      last_apply_error: null,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
    ...overrides,
  };
}

/** A stored org key that works and bills Production. */
const ORG_ACCESS: ApiKeyAccess = {
  verified: true,
  checked_at_unix_secs: 1_790_000_000,
  key_class: 'org_scoped',
  inference: 'ok',
  workspace: { mode: 'selected', id: PROD.id, name: PROD.name },
  workspace_list: 'ok',
  usage_report: 'ok',
  key_type: 'service_account',
  last_error: null,
};

async function pickWorkspace(dialog: HTMLElement, name: RegExp) {
  await user.click(within(dialog).getByRole('combobox', { name: 'Workspace' }));
  await user.click(await screen.findByRole('option', { name }));
}

// ─── DOM helpers ─────────────────────────────────────────────────────────────

const KEY = 'sk-ant-api03-validKeyBody_0123456789-AbCd';
const ADMIN_KEY = 'sk-ant-admin01-adminKeyBody0123456789';
const ENTERPRISE_KEY = 'sk-ant-api01-enterpriseKeyBody0123456';
const OAT_KEY = 'sk-ant-oat01-oauthTokenBody0123456789';

function renderDialog(target: UpstreamConnectTarget) {
  const onClose = vi.fn();
  const onCreated = vi.fn();
  const tree = (next: UpstreamConnectTarget) => (
    <QueryClientProvider client={queryClient}>
      <UpstreamConnectDialog
        target={next}
        onClose={onClose}
        onCreated={onCreated}
      />
    </QueryClientProvider>
  );
  const view = render(tree(target));
  return {
    dialog: screen.getByRole('dialog'),
    onClose,
    onCreated,
    unmount: view.unmount,
    /** The parent re-rendering with new props, as a poll refresh does. */
    retarget: (next: UpstreamConnectTarget) => view.rerender(tree(next)),
  };
}

async function openApiKeyStep() {
  const rendered = renderDialog({ mode: 'create' });
  await user.click(
    within(rendered.dialog).getByRole('button', { name: /Anthropic/ }),
  );
  await user.click(
    within(rendered.dialog).getByRole('button', { name: /API key/ }),
  );
  return rendered;
}

function keyInput(dialog: HTMLElement): HTMLInputElement {
  return within(dialog).getByPlaceholderText(
    /sk-ant-…|Paste the provider key/,
  ) as HTMLInputElement;
}

async function pasteInto(input: HTMLElement, text: string) {
  focusSdk(input);
  await user.paste(text);
}

async function fillField(input: HTMLElement, value: string) {
  const field = input as HTMLInputElement | HTMLTextAreaElement;
  if (field.value) await user.clear(field);
  if (value) {
    await user.type(field, value.replaceAll('{', '{{').replaceAll('[', '[['));
  }
}

async function paste(dialog: HTMLElement, text: string) {
  await pasteInto(keyInput(dialog), text);
}

function railItems(dialog: HTMLElement): HTMLElement[] {
  return within(
    within(dialog).getByRole('list', { name: 'Steps' }),
  ).getAllByRole('listitem');
}

function railTitles(dialog: HTMLElement): string[] {
  return railItems(dialog).map(
    (li) =>
      li.querySelector('span.block.text-label')?.firstChild?.textContent ?? '',
  );
}

function currentStep(dialog: HTMLElement): string {
  const current = railItems(dialog).filter(
    (li) => li.getAttribute('aria-current') === 'step',
  );
  expect(current).toHaveLength(1);
  return (
    current[0]?.querySelector('span.block.text-label')?.firstChild
      ?.textContent ?? ''
  );
}

/** Visible primary buttons; a disabled primary renders as a secondary. */
function primaryButtons(dialog: HTMLElement): HTMLButtonElement[] {
  return within(dialog)
    .getAllByRole('button')
    .filter((b): b is HTMLButtonElement => b.classList.contains('bg-accent'));
}

function alerts(dialog: HTMLElement): HTMLElement[] {
  return within(dialog).queryAllByRole('alert');
}

/** The Key field's error, resolved through `aria-describedby` (UI-AY-06). */
function describedError(input: HTMLElement): string | null {
  expect(input.getAttribute('aria-invalid')).toBe('true');
  const id = input.getAttribute('aria-describedby') ?? '';
  const el = id ? document.getElementById(id) : null;
  expect(el?.className).toContain('text-danger-text');
  return el?.textContent ?? null;
}

/** UI-CP-01 absences: retired wording never renders anywhere. */
const RETIRED_COPY = [
  'checks it again later',
  "upstream's Settings",
  'Changeable in Settings',
  'Working',
  'Unverified',
];
function expectNoRetiredCopy(dialog: HTMLElement) {
  for (const phrase of RETIRED_COPY) {
    expect(dialog.textContent ?? '').not.toContain(phrase);
  }
}

/** UI-CP-02: a nudge names one action and one result. */
function expectOneArrow(el: HTMLElement) {
  expect((el.textContent ?? '').split('→').length - 1).toBe(1);
}

test('dismisses the SDK connect dialog without checking or writing credentials', async () => {
  const agent = createSdkTestAgent();
  const { dialog, onClose, unmount } = await openApiKeyStep();
  onClose.mockImplementation(unmount);
  expect(keyInput(dialog)).toBeDefined();

  const [connect] = await agent.query({ kind: 'dialog' });
  if (!connect) throw new Error('Expected the SDK connect dialog');
  await agent.act([{ ref: connect.ref, action: 'setOpen', args: [false] }]);

  expect(screen.queryByRole('dialog')).toBeNull();
  expect(onClose).toHaveBeenCalledTimes(1);
  expect(preflightCalls()).toHaveLength(0);
  expect(keyWriteCalls()).toHaveLength(0);
});

describe('provider selection and imported credentials', () => {
  test('selects a provider before choosing its credential type', async () => {
    const { dialog } = renderDialog({ mode: 'create' });
    expect(within(dialog).getByText('Choose provider')).toBeDefined();
    expect(
      within(dialog).queryByRole('button', { name: 'Continue' }),
    ).toBeNull();
    expect(
      within(dialog).getAllByRole('button', {
        name: /Anthropic|OpenAI|Gemini/,
      }),
    ).toHaveLength(3);
    expect(dialog.textContent).not.toContain('API key');
    expect(dialog.textContent).not.toContain('Subscription');

    await user.click(within(dialog).getByRole('button', { name: /Gemini/ }));
    expect(
      within(dialog).queryByRole('button', { name: 'Continue' }),
    ).toBeNull();
    expect(
      within(dialog).getByText('Google AI Pro/Ultra via Gemini/Antigravity'),
    ).toBeDefined();
    expect(within(dialog).getByText('Google AI Studio')).toBeDefined();
    expect(
      within(dialog).getByRole('button', { name: /API key/ }),
    ).toBeDefined();
    expect(
      within(dialog).getByRole('button', { name: /Subscription/ }),
    ).toBeDefined();

    const backFromKind = within(dialog).getByRole('button', { name: 'Back' });
    expect(backFromKind.className).toContain('border-subtle-strong');
    await user.click(backFromKind);
    expect(within(dialog).getByText('Choose provider')).toBeDefined();
    await user.click(within(dialog).getByRole('button', { name: /Gemini/ }));
    await user.click(within(dialog).getByRole('button', { name: /API key/ }));
    expect(currentStep(dialog)).toBe('Key');
  });

  test('resets a checked API-key draft when switching providers', async () => {
    route = (call) =>
      call.path === PREFLIGHT
        ? { status: 200, body: BOUND }
        : { status: 404, body: {} };
    const { dialog } = renderDialog({ mode: 'create' });
    await user.click(within(dialog).getByRole('button', { name: /Anthropic/ }));
    await user.click(within(dialog).getByRole('button', { name: /API key/ }));
    await paste(dialog, KEY);
    await within(dialog).findByText('Key verified');
    await user.click(within(dialog).getByRole('button', { name: 'Back' }));
    await user.click(within(dialog).getByRole('button', { name: 'Back' }));
    await user.click(within(dialog).getByRole('button', { name: 'Back' }));
    await user.click(within(dialog).getByRole('button', { name: /OpenAI/ }));
    await user.click(within(dialog).getByRole('button', { name: /API key/ }));
    const input = await within(dialog).findByPlaceholderText(
      'Paste the provider key',
    );
    expect((input as HTMLInputElement).value).toBe('');
    expect(within(dialog).getByText('https://api.openai.com')).toBeDefined();
    expect(within(dialog).queryByText('Key verified')).toBeNull();
  });

  test.each([
    ['OpenAI', 'openai_api_key', 'openai-test-key'],
    ['Gemini', 'gemini_api_key', 'AIza-test-key_123'],
    ['xAI (Grok)', 'xai_api_key', 'xai-test-key'],
    ['Muse (Meta)', 'muse_api_key', 'LLM_1_test'],
  ] as const)(
    'creates a provider API-key upstream through provider preflight (%s)',
    async (label, kind, key) => {
      const created = upstream({
        id: `created-${kind}`,
        name: `${label} production`,
        kind,
      });
      route = (call) => {
        if (call.path === PREFLIGHT)
          return {
            status: 200,
            body: wire({
              verdict: 'ok',
              keyClass: 'unknown',
              inference: 'ok',
            }),
          };
        if (call.path === UPSTREAMS) return { status: 201, body: created };
        if (call.path === `${UPSTREAMS}/${created.id}/api-key`)
          return { status: 200, body: created };
        return { status: 404, body: {} };
      };
      const { dialog, onCreated } = renderDialog({ mode: 'create' });
      await user.click(
        within(dialog).getByRole('button', {
          name: new RegExp(label.replace(/[()]/g, '\\$&')),
        }),
      );
      await user.click(within(dialog).getByRole('button', { name: /API key/ }));
      await paste(dialog, key);
      await within(dialog).findByText(`${label} key verified`);
      expect(within(dialog).queryByText(/Workspace|Anthropic/)).toBeNull();
      await fillField(
        within(dialog).getByLabelText('Upstream name'),
        `${label} production`,
      );
      await user.click(
        within(dialog).getByRole('button', { name: 'Add upstream' }),
      );
      await act(async () => {});
      expect(preflightCalls()[0]?.body).toEqual({
        kind,
        api_key_value: key,
      });
      expect(calls.find((call) => call.path === UPSTREAMS)?.body).toEqual({
        name: `${label} production`,
        kind,
      });
      expect(keyWriteCalls()[0]?.body).toEqual({ api_key_value: key });
      expect(keyWriteCalls()[0]?.headers.get('if-match')).toBe('W/"7"');
      expect(onCreated).toHaveBeenCalledWith(created);
      cleanup();
    },
  );
});

describe('provider-native API-key checks', () => {
  test('rejection stays inline and does not save', async () => {
    route = (call) =>
      call.path === PREFLIGHT
        ? {
            status: 200,
            body: wire({
              verdict: 'rejected',
              inference: 'denied',
              remediation: ['key_invalid'],
            }),
          }
        : { status: 404, body: {} };
    const rendered = renderDialog({ mode: 'create' });
    await user.click(
      within(rendered.dialog).getByRole('button', { name: /OpenAI/ }),
    );
    await user.click(
      within(rendered.dialog).getByRole('button', { name: /API key/ }),
    );
    await paste(rendered.dialog, 'openai-invalid-key');
    const alert = await within(rendered.dialog).findByRole('alert');
    expect(alert.textContent).toContain('OpenAI rejected this key');
    expect(calls.filter((call) => call.path === UPSTREAMS)).toHaveLength(0);
  });

  test('unreachable check offers an explicit unverified save', async () => {
    route = (call) =>
      call.path === PREFLIGHT
        ? {
            status: 200,
            body: wire({
              verdict: 'unreachable',
              inference: 'unverified',
              remediation: ['probe_unreachable'],
            }),
          }
        : { status: 200, body: upstream({ kind: 'gemini_api_key' }) };
    const rendered = renderDialog({ mode: 'create' });
    await user.click(
      within(rendered.dialog).getByRole('button', { name: /Gemini/ }),
    );
    await user.click(
      within(rendered.dialog).getByRole('button', { name: /API key/ }),
    );
    await paste(rendered.dialog, 'AIza-unreachable-key');
    await user.click(
      within(rendered.dialog).getByRole('button', {
        name: 'Save without checking',
      }),
    );
    expect(
      within(rendered.dialog).getByRole('heading', {
        name: 'Key not verified',
      }),
    ).toBeTruthy();
    await fillField(
      within(rendered.dialog).getByLabelText('Upstream name'),
      'Gemini unverified',
    );
    await user.click(
      within(rendered.dialog).getByRole('button', { name: 'Add upstream' }),
    );
    await act(async () => {});
    expect(calls.find((call) => call.path === UPSTREAMS)?.body).toEqual({
      name: 'Gemini unverified',
      kind: 'gemini_api_key',
    });
    expect(keyWriteCalls()[0]?.body).toEqual({
      api_key_value: 'AIza-unreachable-key',
      skip_preflight: true,
    });
  });
});

test('saves optional OpenAI project provenance without workspace fields', async () => {
  const created = upstream({ kind: 'openai_api_key' });
  route = (call) =>
    call.path === PREFLIGHT
      ? { status: 200, body: wire({ verdict: 'ok', inference: 'ok' }) }
      : { status: 200, body: created };
  const rendered = renderDialog({ mode: 'create' });
  await user.click(
    within(rendered.dialog).getByRole('button', { name: /OpenAI/ }),
  );
  await user.click(
    within(rendered.dialog).getByRole('button', { name: /API key/ }),
  );
  await paste(rendered.dialog, 'sk-proj-with-provenance');
  await within(rendered.dialog).findByRole('heading', {
    name: 'OpenAI key verified',
  });
  await fillField(
    within(rendered.dialog).getByLabelText('Project ID'),
    'proj-production',
  );
  await fillField(
    within(rendered.dialog).getByLabelText('Upstream name'),
    'OpenAI production',
  );
  await user.click(
    within(rendered.dialog).getByRole('button', { name: 'Add upstream' }),
  );
  await act(async () => {});
  const body = calls.find((call) => call.path === UPSTREAMS)?.body as Record<
    string,
    unknown
  >;
  expect(body).toMatchObject({
    kind: 'openai_api_key',
    project_id: 'proj-production',
  });
  expect(body).not.toHaveProperty('workspace_id');
  expect(body).not.toHaveProperty('clear_workspace_id');
});

test('does not preflight or save an empty custom endpoint', async () => {
  route = () => ({
    status: 200,
    body: wire({ verdict: 'ok', inference: 'ok' }),
  });
  const rendered = renderDialog({ mode: 'create' });
  await user.click(
    within(rendered.dialog).getByRole('button', { name: /OpenAI/ }),
  );
  await user.click(
    within(rendered.dialog).getByRole('button', { name: /API key/ }),
  );
  await user.click(
    within(rendered.dialog).getByRole('button', {
      name: 'Use a custom endpoint',
    }),
  );
  await paste(rendered.dialog, 'sk-proj-empty-endpoint');
  expect(within(rendered.dialog).getByRole('alert').textContent).toContain(
    'Enter a custom endpoint before checking the key.',
  );
  expect(preflightCalls()).toHaveLength(0);
});

describe('provider-native replacement', () => {
  test.each([
    ['openai_api_key', 'OpenAI', 'openai-replacement-key'],
    ['gemini_api_key', 'Gemini', 'AIza-replacement-key'],
  ] as const)(
    'replaces %s without Anthropic workspace fields',
    async (kind, label, key) => {
      const existing = upstream({
        kind,
        base_url: `https://${label.toLowerCase()}.example.com`,
        spec_revision: 12,
      });
      route = (call) =>
        call.path === PREFLIGHT
          ? {
              status: 200,
              body: wire({ verdict: 'ok', inference: 'ok' }),
            }
          : { status: 200, body: upstream({ ...existing, spec_revision: 13 }) };
      const { dialog, onClose } = renderDialog({
        mode: 'replace',
        upstream: existing,
      });
      await paste(dialog, key);
      await within(dialog).findByRole('heading', {
        name: `${label} key verified`,
      });
      expect(preflightCalls()[0]?.body).toEqual({
        kind,
        api_key_value: key,
        base_url: existing.base_url,
      });
      await user.click(
        within(dialog).getByRole('button', { name: 'Save key' }),
      );
      await act(async () => {});
      const put = calls.find((call) => call.method === 'PUT');
      expect(put?.headers.get('if-match')).toBe('W/"12"');
      expect(put?.body).toEqual({ api_key_value: key });
      expect(put?.body).not.toHaveProperty('workspace_id');
      expect(put?.body).not.toHaveProperty('clear_workspace_id');
      expect(onClose).toHaveBeenCalledTimes(1);
    },
  );
});

// ─── Kind step and rail ──────────────────────────────────────────────────────

describe('kind step and rail (UI-D-01, UI-D-02, UI-D-03, UI-AY-03)', () => {
  test('UI-D-01: provider then kind cards; choosing API key goes straight to Key', async () => {
    const { dialog } = renderDialog({ mode: 'create' });
    expect(within(dialog).getByText('Choose provider')).toBeDefined();
    expect(
      within(dialog).queryByRole('button', { name: 'Continue' }),
    ).toBeNull();
    await user.click(within(dialog).getByRole('button', { name: /Anthropic/ }));
    const subscription = within(dialog).getByRole('button', {
      name: /Subscription/,
    });
    expect(subscription.textContent).not.toContain('Recommended');
    expect(
      within(dialog).getByRole('button', { name: /API key/ }),
    ).toBeDefined();
    expect(
      within(dialog).getByRole('button', { name: /Workload identity \(WIF\)/ }),
    ).toBeDefined();
    expect(currentStep(dialog)).toBe('Connect');
    expect(
      within(dialog).queryByRole('button', { name: 'Continue' }),
    ).toBeNull();

    await user.click(within(dialog).getByRole('button', { name: /API key/ }));
    expect(railTitles(dialog)).toEqual([
      'Provider',
      'Connect',
      'Key',
      'Name & save',
    ]);
    expect(currentStep(dialog)).toBe('Key');
  });

  test('UI-D-02 / UI-AY-03: exactly one current step, done and upcoming announced', async () => {
    const { dialog } = await openApiKeyStep();
    const ol = within(dialog).getByRole('list', { name: 'Steps' });
    expect(ol.tagName).toBe('OL');
    expect(ol.querySelectorAll('[aria-current="step"]')).toHaveLength(1);
    const items = railItems(dialog);
    const current = items.find(
      (item) => item.getAttribute('aria-current') === 'step',
    );
    const done = items.filter((item) => item.textContent?.includes('(done)'));
    const upcoming = items.filter((item) =>
      item.textContent?.includes('(upcoming)'),
    );
    expect(done.length).toBeGreaterThan(0);
    expect(current?.textContent).toContain('(current)');
    expect(upcoming.length).toBeGreaterThan(0);
    expect(current?.querySelector('.bg-selected')).not.toBeNull();
    expect(done[0]?.querySelector('.bg-selected')).toBeNull();
    const line = within(dialog).getByText(/^Step \d+ of \d+$/).parentElement;
    expect(line?.getAttribute('aria-live')).toBe('polite');
    expect(line?.getAttribute('aria-atomic')).toBe('true');
    expect(line?.textContent).toMatch(/^Step \d+ of \d+ · \S/);
  });

  test('UI-D-03: rail shape per branch', async () => {
    const { dialog } = await openApiKeyStep();
    // Guide is inserted before Key.
    await user.click(
      within(dialog).getByRole('button', { name: "Don't have a key?" }),
    );
    expect(railTitles(dialog)).toEqual([
      'Provider',
      'Connect',
      'Create the key',
      'Key',
      'Name & save',
    ]);
    expect(currentStep(dialog)).toBe('Create the key');
    await user.click(
      within(dialog).getByRole('button', { name: 'Paste a key instead' }),
    );
    expect(currentStep(dialog)).toBe('Key');
    cleanup();

    // Org-scoped: Workspace joins the rail once the key asks for one.
    route = () => ({ status: 200, body: ORG_LIST });
    const org = await openApiKeyStep();
    expect(railTitles(org.dialog)).toEqual([
      'Provider',
      'Connect',
      'Key',
      'Name & save',
    ]);
    await paste(org.dialog, KEY);
    await within(org.dialog).findByText('Pick a workspace');
    expect(railTitles(org.dialog)).toEqual([
      'Provider',
      'Connect',
      'Key',
      'Workspace',
      'Name & save',
    ]);
    expect(currentStep(org.dialog)).toBe('Workspace');
    cleanup();

    // Replace: no provider or kind selection, the last step reads Save.
    const replace = renderDialog({ mode: 'replace', upstream: upstream() });
    expect(railTitles(replace.dialog)).toEqual(['Key', 'Save']);
    expect(currentStep(replace.dialog)).toBe('Key');
  });
});

// ─── Key step ────────────────────────────────────────────────────────────────

describe('key step (UI-D-06…11, UI-D-22, UI-D-27, UI-D-29, UI-D-31, UI-D-32)', () => {
  test('UI-D-06: a clean paste checks itself; typing waits for Check key / Enter', async () => {
    const pending = Promise.withResolvers<Reply>();
    route = () => pending.promise;
    const { dialog } = await openApiKeyStep();
    await paste(dialog, `  ${KEY}\n`);
    expect(preflightCalls()).toHaveLength(1);
    expect(preflightCalls()[0]?.body).toEqual({ api_key_value: KEY });
    expect(
      within(dialog).getByRole('button', { name: 'Checking…' }),
    ).toBeTruthy();
    await act(async () => {
      pending.resolve({ status: 200, body: BOUND });
    });
    await within(dialog).findByText('Key verified');
    cleanup();

    calls = [];
    route = () => ({ status: 200, body: BOUND });
    const typed = await openApiKeyStep();
    await fillField(keyInput(typed.dialog), KEY);
    expect(preflightCalls()).toHaveLength(0);
    await user.keyboard('{Enter}');
    expect(preflightCalls()).toHaveLength(1);
    await within(typed.dialog).findByText('Key verified');
  });

  test('UI-AY-01: the key field keeps focus through a check and its rejection', async () => {
    const pending = Promise.withResolvers<Reply>();
    route = () => pending.promise;
    const { dialog } = await openApiKeyStep();
    const input = keyInput(dialog);
    focusSdk(input);
    await paste(dialog, KEY);
    expect(preflightCalls()).toHaveLength(1);
    // Busy, not disabled: a disabled focused field drops focus to <body>.
    expect(input.disabled).toBe(false);
    expect(input.readOnly).toBe(true);
    expect(input.getAttribute('aria-busy')).toBe('true');
    expect(document.activeElement).toBe(input);
    await act(async () => {
      pending.resolve({ status: 200, body: rejected('key_invalid') });
    });
    expect(alerts(dialog)).toHaveLength(1);
    expect(keyInput(dialog)).toBe(input);
    expect(input.readOnly).toBe(false);
    expect(input.hasAttribute('aria-busy')).toBe(false);
    expect(document.activeElement).toBe(input);
  });

  test.each([
    [
      'UI-D-07 admin',
      ADMIN_KEY,
      "This is an Admin key — it manages the org and can't call models.",
      'Use a standard API key → get inference. How to create a key',
    ],
    [
      'UI-D-08 enterprise',
      ENTERPRISE_KEY,
      "This is an Enterprise management key — it can't call models.",
      'Use a Console API key → paste it here. How to create a key',
    ],
  ])(
    '%s: gated before any request, one alert, Guide in the notice',
    async (_, key, fieldError, notice) => {
      const { dialog } = await openApiKeyStep();
      await paste(dialog, key);
      expect(preflightCalls()).toHaveLength(0);
      expect(keyInput(dialog).value).toBe(key);
      expect(describedError(keyInput(dialog))).toBe(fieldError);
      const [alert, ...rest] = alerts(dialog);
      expect(rest).toHaveLength(0);
      expect(alert?.textContent).toBe(notice);
      expectOneArrow(alert as HTMLElement);
      expect(
        within(dialog).getByRole('button', { name: 'Check key' }),
      ).toHaveProperty('disabled', true);
      expect(
        within(dialog).queryByRole('button', { name: "Don't have a key?" }),
      ).toBeNull();
      expectNoRetiredCopy(dialog);
      await user.click(
        within(alert as HTMLElement).getByRole('button', {
          name: 'How to create a key',
        }),
      );
      expect(currentStep(dialog)).toBe('Create the key');
    },
  );

  test('UI-D-09: an OAuth token swaps the primary for Sign in with Claude', async () => {
    route = (call) =>
      call.path === '/admin/v1/oauth/draft/start'
        ? {
            status: 200,
            body: {
              authorize_url: 'https://claude.ai/oauth/authorize?state=s',
              state_token: 'draft-state',
            },
          }
        : { status: 404, body: {} };
    const { dialog } = await openApiKeyStep();
    await paste(dialog, OAT_KEY);
    expect(preflightCalls()).toHaveLength(0);
    expect(describedError(keyInput(dialog))).toBe(
      'That is an OAuth token, not an API key — it expires and cc-lb cannot refresh it.',
    );
    const [alert, ...rest] = alerts(dialog);
    expect(rest).toHaveLength(0);
    expect(alert?.textContent).toBe(
      "Sign in with Claude → get a managed session.Workload identity federation tokens won't work either.",
    );
    expect(
      within(dialog).queryByRole('button', { name: 'Check key' }),
    ).toBeNull();
    expect(primaryButtons(dialog).map((b) => b.textContent)).toEqual([
      'Sign in with Claude instead',
    ]);
    await user.click(
      within(dialog).getByRole('button', {
        name: 'Sign in with Claude instead',
      }),
    );
    expect(railTitles(dialog)).toEqual([
      'Provider',
      'Connect',
      'Sign in',
      'Paste code',
      'Name & save',
    ]);
    expect(currentStep(dialog)).toBe('Sign in');
  });

  test('UI-D-10: s01–s03 share one danger field error and one notice tone', async () => {
    const tones: string[] = [];
    for (const key of [ADMIN_KEY, ENTERPRISE_KEY, OAT_KEY]) {
      const { dialog } = await openApiKeyStep();
      await paste(dialog, key);
      describedError(keyInput(dialog));
      tones.push(alerts(dialog)[0]?.getAttribute('data-tone') ?? '');
      cleanup();
    }
    expect(new Set(tones).size).toBe(1);
  });

  test('UI-D-11: exactly one help path per key state', async () => {
    const helpPaths = (dialog: HTMLElement) =>
      within(dialog)
        .queryAllByRole('button', {
          name: /^(Don't have a key\?|How to create a key)$/,
        })
        .map((button) => button.textContent);

    // Stay in the key step while editing, as an operator does. Reopening the
    // full provider/kind wizard for every key state only repeats UI-D-01.
    const { dialog } = await openApiKeyStep();
    expect(helpPaths(dialog)).toEqual(["Don't have a key?"]);

    for (const key of [ADMIN_KEY, ENTERPRISE_KEY]) {
      await paste(dialog, key);
      expect(helpPaths(dialog)).toEqual(['How to create a key']);
    }

    await paste(dialog, OAT_KEY);
    expect(helpPaths(dialog)).toEqual(["Don't have a key?"]);
    expect(calls).toHaveLength(0);

    route = () => ({ status: 200, body: rejected('key_invalid') });
    await paste(dialog, KEY);
    await within(dialog).findByText(
      "Anthropic rejected this key — check for a typo, or it's expired or deleted.",
    );
    expect(helpPaths(dialog)).toEqual(['How to create a key']);

    await user.click(
      within(dialog).getByRole('button', {
        name: 'Use a custom endpoint',
      }),
    );
    const baseUrl = within(dialog).getByRole('textbox', { name: /Base URL/ });
    await fillField(baseUrl, 'https://proxy.example.com');
    await paste(dialog, KEY);
    await within(dialog).findByText('Your endpoint rejected this key.');
    expect(helpPaths(dialog)).toEqual([]);

    await fillField(baseUrl, '');
    route = () => ({ status: 200, body: UNREACHABLE });
    await paste(dialog, KEY);
    await within(dialog).findByRole('alert');
    expect(helpPaths(dialog)).toEqual(["Don't have a key?"]);
    expect(preflightCalls()).toHaveLength(2);
  });

  test('UI-D-27 / UI-AY-04 / UI-CP-08: custom endpoint disclosure', async () => {
    route = () => ({ status: 200, body: rejected('key_invalid') });
    const { dialog } = await openApiKeyStep();
    // Principle 7: Base URL only behind the disclosure in the dialog.
    expect(
      within(dialog).queryByRole('textbox', { name: /Base URL/ }),
    ).toBeNull();
    const opener = within(dialog).getByRole('button', {
      name: 'Use a custom endpoint',
    });
    expect(opener.getAttribute('aria-expanded')).toBe('false');
    const controls = opener.getAttribute('aria-controls');
    expect(controls).toBeTruthy();

    await user.click(opener);
    const field = within(dialog).getByRole('textbox', {
      name: /Base URL/,
    }) as HTMLInputElement;
    expect(field.id).toBe(controls);
    expect(field.value).toBe('');
    expect(document.activeElement).toBe(field);
    const fold = within(dialog).getByRole('button', {
      name: 'Use the default endpoint',
    });
    expect(fold.getAttribute('aria-expanded')).toBe('true');
    expect(
      document.getElementById(fold.getAttribute('aria-controls') ?? ''),
    ).toBe(field);

    // A rejection on the custom host, then a URL edit clears it.
    await fillField(field, 'https://proxy.example.com');
    await paste(dialog, KEY);
    expect(preflightCalls()[0]?.body).toEqual({
      api_key_value: KEY,
      base_url: 'https://proxy.example.com',
    });
    const notice = await within(dialog).findByRole('alert');
    expect(notice.textContent).toBe('Check the key and Base URL → Check key.');
    await fillField(field, 'https://proxy2.example.com');
    expect(alerts(dialog)).toHaveLength(0);

    await user.click(fold);
    const reopened = within(dialog).getByRole('button', {
      name: 'Use a custom endpoint',
    });
    expect(document.activeElement).toBe(reopened);
    expect(
      within(dialog).queryByRole('textbox', { name: /Base URL/ }),
    ).toBeNull();
    cleanup();

    // Hidden in replace mode.
    const replace = renderDialog({ mode: 'replace', upstream: upstream() });
    expect(
      within(replace.dialog).queryByRole('button', {
        name: 'Use a custom endpoint',
      }),
    ).toBeNull();
  });

  test('UI-D-28: a custom endpoint skips the client gate; the server verdict renders the same', async () => {
    route = () => ({ status: 200, body: rejected('key_admin') });
    const { dialog } = await openApiKeyStep();
    await user.click(
      within(dialog).getByRole('button', { name: 'Use a custom endpoint' }),
    );
    await fillField(
      within(dialog).getByRole('textbox', { name: /Base URL/ }),
      'http://127.0.0.1:9',
    );
    await paste(dialog, ADMIN_KEY);
    expect(preflightCalls()).toHaveLength(1);
    await within(dialog).findByRole('alert');
    expect(describedError(keyInput(dialog))).toBe(
      "This is an Admin key — it manages the org and can't call models.",
    );
    expect(alerts(dialog)[0]?.textContent).toContain(
      'Use a standard API key → get inference.',
    );
  });

  test('an Anthropic near-miss URL is a custom endpoint the check sends', async () => {
    route = () => ({ status: 200, body: rejected('key_invalid') });
    for (const nearMiss of [
      'https://api.anthropic.com/v1/',
      'https://api.anthropic.com/?x=1',
      'https://api.anthropic.com/#frag',
    ]) {
      const { dialog } = await openApiKeyStep();
      await user.click(
        within(dialog).getByRole('button', { name: 'Use a custom endpoint' }),
      );
      await fillField(
        within(dialog).getByRole('textbox', { name: /Base URL/ }),
        nearMiss,
      );
      await paste(dialog, KEY);
      expect(preflightCalls().at(-1)?.body).toEqual({
        api_key_value: KEY,
        base_url: nearMiss,
      });
      cleanup();
    }
  });

  test('UI-D-31: a hidden character is a field error and never a request', async () => {
    for (const hidden of ['\u200B', '\u00A0']) {
      const { dialog } = await openApiKeyStep();
      await paste(dialog, `sk-ant-api03-ab${hidden}cd0123456789`);
      expect(describedError(keyInput(dialog))).toBe(KEY_CHARACTERS_REASON);
      expect(alerts(dialog)).toHaveLength(0);
      expect(
        within(dialog).getByRole('button', { name: 'Check key' }),
      ).toHaveProperty('disabled', true);
      cleanup();
    }
    expect(preflightCalls()).toHaveLength(0);
  });

  test('UI-D-32: server invalid_input on the key renders as the Key field error', async () => {
    route = () => ({
      status: 400,
      body: {
        error: 'invalid_input',
        field: 'api_key_value',
        reason: 'API keys contain no spaces or line breaks',
      },
    });
    const { dialog } = await openApiKeyStep();
    await paste(dialog, KEY);
    await within(dialog).findByText(
      'API keys contain no spaces or line breaks',
    );
    expect(describedError(keyInput(dialog))).toBe(
      'API keys contain no spaces or line breaks',
    );
    expect(alerts(dialog)).toHaveLength(0);
    expect(
      within(dialog).queryByText(/cc-lb couldn't check the key/),
    ).toBeNull();
    expect(
      within(dialog).queryByRole('button', { name: 'Try again' }),
    ).toBeNull();
    expect(toast.error).not.toHaveBeenCalled();
  });

  test('UI-D-23 / UI-AY-05: an unknown workspace is one warning alert in manual mode', async () => {
    const missing = 'wrkspc_01MissingWorkspace0000';
    route = (call) => ({
      status: 200,
      body: carriesWorkspace(call)
        ? wire({
            verdict: 'needs_workspace',
            keyClass: 'org_scoped',
            workspaceList: 'denied',
            remediation: ['workspace_not_found'],
          })
        : ORG_DENIED,
    });
    const { dialog } = await openApiKeyStep();
    await paste(dialog, KEY);
    await within(dialog).findByText('Pick a workspace');
    const input = within(dialog).getByPlaceholderText('wrkspc_…');
    await fillField(input, missing);
    await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
    const alert = await within(dialog).findByRole('alert');
    expect(alerts(dialog)).toHaveLength(1);
    expect(alert.getAttribute('data-tone')).toBe('warning');
    expect(alert.textContent).toBe(
      `This key can't see workspace ${missing} — check the id, or the key's account lacks access.`,
    );
    expect(input.getAttribute('aria-invalid')).toBe('true');
    expect((input as HTMLInputElement).value).toBe(missing);
    expect(toast.error).not.toHaveBeenCalled();
  });

  test('UI-D-22: a malformed workspace id is caught without a request', async () => {
    route = () => ({ status: 200, body: ORG_DENIED });
    const { dialog } = await openApiKeyStep();
    await paste(dialog, KEY);
    await within(dialog).findByText('Pick a workspace');
    const input = within(dialog).getByPlaceholderText('wrkspc_…');
    await fillField(input, 'ws_123');
    await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
    expect(preflightCalls()).toHaveLength(1);
    expect((input as HTMLInputElement).value).toBe('ws_123');
    // UI-AY-06 on the workspace input.
    expect(describedError(input)).toBe('Workspace IDs start with wrkspc_.');
    // WorkspaceIdHelp line 2 is a nudge (UI-CP-02).
    const help = within(dialog).getByText(/Open Workspaces in Console/)
      .parentElement as HTMLElement;
    expectOneArrow(help);
    expect(
      within(dialog).getByText(
        "This key's account lacks the role to list workspaces.",
      ),
    ).toBeTruthy();
  });
});

// ─── Notices, alerts, Finish ─────────────────────────────────────────────────

describe('notices and Finish (UI-AY-05, UI-CP-01/02/05/07)', () => {
  test('UI-AY-05: forbidden and unreachable are one alert; request failure is one alert', async () => {
    route = () => ({ status: 200, body: FORBIDDEN });
    const forbidden = await openApiKeyStep();
    await paste(forbidden.dialog, KEY);
    const f = await within(forbidden.dialog).findByRole('alert');
    expect(alerts(forbidden.dialog)).toHaveLength(1);
    expect(f.textContent).toBe(
      "Valid key, but Anthropic won't let it count tokens. Save anyway → add it unverified.",
    );
    expect(primaryButtons(forbidden.dialog).map((b) => b.textContent)).toEqual([
      'Check key',
    ]);
    await user.click(
      within(forbidden.dialog).getByRole('button', { name: 'Save anyway' }),
    );
    expect(
      within(forbidden.dialog).getByText('Key not verified', {
        selector: 'h3',
      }),
    ).toBeTruthy();
    expect(
      within(forbidden.dialog).getByText(
        "Anthropic accepted the key but wouldn't let it count tokens. The upstream shows Key not verified until a re-check passes.",
      ),
    ).toBeTruthy();
    expectNoRetiredCopy(forbidden.dialog);
    cleanup();

    route = () => ({ status: 200, body: UNREACHABLE });
    const down = await openApiKeyStep();
    await paste(down.dialog, KEY);
    const d = await within(down.dialog).findByRole('alert');
    expect(alerts(down.dialog)).toHaveLength(1);
    expect(d.textContent).toBe(
      "Couldn't reach Anthropic. Try again → check the key.",
    );
    expect(primaryButtons(down.dialog).map((b) => b.textContent)).toEqual([
      'Try again',
    ]);
    await user.click(
      within(down.dialog).getByRole('button', {
        name: 'Save without checking',
      }),
    );
    // D-UX4: no promise that cc-lb checks it later.
    expect(
      within(down.dialog).getByText(
        'The upstream shows Key not verified until a Re-check passes.',
      ),
    ).toBeTruthy();
    expectNoRetiredCopy(down.dialog);
    cleanup();

    route = () => ({
      status: 503,
      body: { error: 'storage_unavailable', message: 'database is down' },
    });
    const broken = await openApiKeyStep();
    await paste(broken.dialog, KEY);
    const b = await within(broken.dialog).findByRole('alert');
    expect(alerts(broken.dialog)).toHaveLength(1);
    expect(b.textContent).toContain(
      "cc-lb couldn't check the key: database is down",
    );
    expect(within(b).getByRole('button', { name: 'Try again' })).toBeTruthy();
    expect(toast.error).not.toHaveBeenCalled();
  });

  test('UI-D-15 copy: an unreachable custom endpoint names the endpoint', async () => {
    route = () => ({ status: 200, body: UNREACHABLE });
    const { dialog } = await openApiKeyStep();
    await user.click(
      within(dialog).getByRole('button', { name: 'Use a custom endpoint' }),
    );
    await fillField(
      within(dialog).getByRole('textbox', { name: /Base URL/ }),
      'http://127.0.0.1:9',
    );
    await paste(dialog, KEY);
    const alert = await within(dialog).findByRole('alert');
    expect(alert.textContent).toBe(
      "Couldn't reach your endpoint. Try again → check the key.",
    );
  });

  test('UI-CP-01 / UI-CP-07: Finish facts for a bound key', async () => {
    route = () => ({ status: 200, body: BOUND });
    const { dialog } = await openApiKeyStep();
    await paste(dialog, KEY);
    await within(dialog).findByText('Key verified');
    expect(
      within(dialog).getByText('Check what it can do, then name the upstream.'),
    ).toBeTruthy();
    const inference = within(dialog).getByText('Key accepted');
    // A StatusBadge (dot + phrase), never plain text.
    expect(
      inference.parentElement?.querySelector('.status-dot.ok'),
    ).not.toBeNull();
    expect(within(dialog).getByText('Fixed by the key')).toBeTruthy();
    expect(within(dialog).getByText('Estimates only')).toBeTruthy();
    const fix = within(dialog).getByText(
      'Replace it with an All workspaces key → get reported usage.',
    );
    expectOneArrow(fix);
    // Steady-state limit: a status, not an alert.
    expect(alerts(dialog)).toHaveLength(0);
    expect(primaryButtons(dialog).map((b) => b.textContent)).toEqual([
      'Add upstream',
    ]);
    expectNoRetiredCopy(dialog);
  });

  test('UI-CP-01: Finish facts for an org key with a picked workspace', async () => {
    route = (call) => ({
      status: 200,
      body: carriesWorkspace(call) ? ORG_SELECTED : ORG_LIST,
    });
    const { dialog } = await openApiKeyStep();
    await paste(dialog, KEY);
    await within(dialog).findByText('Pick a workspace');
    expect(
      within(dialog).getByText('You can change this later in Access.'),
    ).toBeTruthy();
    // No silent default: the first listed workspace is not preselected.
    expect(
      within(dialog).getByRole('button', { name: 'Continue' }),
    ).toHaveProperty('disabled', true);
    await pickWorkspace(dialog, /Production/);
    expect(primaryButtons(dialog).map((b) => b.textContent)).toEqual([
      'Continue',
    ]);
    await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
    await within(dialog).findByText('Key verified');
    expect(preflightCalls()[1]?.body).toEqual({
      api_key_value: KEY,
      workspace_id: PROD.id,
    });
    expect(within(dialog).getByText('Production')).toBeTruthy();
    expect(within(dialog).getByText('Change it later in Access')).toBeTruthy();
    expect(within(dialog).getByText('Reported by Anthropic')).toBeTruthy();
    expect(within(dialog).getByText('Service account')).toBeTruthy();
    expect(
      (
        within(dialog).getByRole('textbox', {
          name: /Upstream name/,
        }) as HTMLInputElement
      ).value,
    ).toBe('Production API key');
    expectNoRetiredCopy(dialog);
  });

  test('UI-CP-01: Finish on a custom endpoint keeps estimates', async () => {
    route = () => ({ status: 200, body: CUSTOM_OK });
    const { dialog } = await openApiKeyStep();
    await user.click(
      within(dialog).getByRole('button', { name: 'Use a custom endpoint' }),
    );
    await fillField(
      within(dialog).getByRole('textbox', { name: /Base URL/ }),
      'https://proxy.example.com',
    );
    await paste(dialog, KEY);
    await within(dialog).findByText('Key verified');
    expect(
      within(dialog).getByText(
        'Org checks (workspaces, usage reporting) need api.anthropic.com — usage stays estimated.',
      ),
    ).toBeTruthy();
  });

  test('UI-D-30: Cancel abandons without creating anything', async () => {
    route = () => ({ status: 200, body: BOUND });
    const { dialog, onClose } = await openApiKeyStep();
    await paste(dialog, KEY);
    await within(dialog).findByText('Key verified');
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(calls.filter((c) => c.path === UPSTREAMS)).toHaveLength(0);
  });
});

// ─── Save ────────────────────────────────────────────────────────────────────

describe('save (UI-D-33, UI-R-03, D-UX1 inlineError)', () => {
  test('UI-D-33: a key revoked between Check and Add goes back to Key with one alert and no toast', async () => {
    let keyRejected = true;
    route = (call) => {
      if (call.path === PREFLIGHT) return { status: 200, body: BOUND };
      if (call.path === UPSTREAMS) return { status: 201, body: upstream() };
      if (keyRejected) {
        return {
          status: 400,
          body: {
            error: { code: 'key_invalid', message: 'The key was revoked.' },
          },
        };
      }
      return { status: 200, body: upstream({ spec_revision: 8 }) };
    };
    const { dialog, onCreated } = await openApiKeyStep();
    await paste(dialog, KEY);
    await within(dialog).findByText('Key verified');
    await user.click(
      within(dialog).getByRole('button', { name: 'Add upstream' }),
    );
    await within(dialog).findByText(
      "Anthropic rejected this key — check for a typo, or it's expired or deleted.",
    );
    expect(currentStep(dialog)).toBe('Key');
    expect(alerts(dialog)).toHaveLength(1);
    expect(toast.error).not.toHaveBeenCalled();
    expect(onCreated).not.toHaveBeenCalled();
    const create = calls.filter(
      (c) => c.method === 'POST' && c.path === UPSTREAMS,
    );
    expect(create).toHaveLength(1);
    expect(create[0]?.body).toEqual({
      name: 'Anthropic API key',
      kind: 'anthropic_api_key',
    });
    expect(keyWriteCalls()[0]?.body).toEqual({
      api_key_value: KEY,
      clear_workspace_id: true,
    });

    keyRejected = false;
    await paste(dialog, KEY);
    await within(dialog).findByText('Key verified');
    await user.click(
      within(dialog).getByRole('button', { name: 'Add upstream' }),
    );
    await vi.waitFor(() => expect(onCreated).toHaveBeenCalledTimes(1));
    expect(calls.filter((call) => call.path === UPSTREAMS)).toHaveLength(1);
    expect(keyWriteCalls()).toHaveLength(2);
    expect(keyWriteCalls()[1]?.path).toBe(
      '/admin/v1/upstreams/up-api-1/api-key',
    );
  });

  test('UI-D-33: a non-§5 save failure is one danger alert on the step, no toast', async () => {
    route = (call) =>
      call.path === PREFLIGHT
        ? { status: 200, body: BOUND }
        : {
            status: 409,
            body: { error: 'stale_revision', message: 'stale revision' },
          };
    const { dialog } = renderDialog({ mode: 'replace', upstream: upstream() });
    await paste(dialog, KEY);
    await within(dialog).findByText('Key verified');
    await user.click(within(dialog).getByRole('button', { name: 'Save key' }));
    const alert = await within(dialog).findByRole('alert');
    expect(alerts(dialog)).toHaveLength(1);
    expect(alert.getAttribute('data-tone')).toBe('danger');
    expect(alert.textContent).toBe(STALE_EDITOR_MESSAGE);
    expect(currentStep(dialog)).toBe('Save');
    expect(toast.error).not.toHaveBeenCalled();
  });

  test('a poll refresh to a newer revision does not let Save overwrite it', async () => {
    // The server's optimistic lock: only the current revision is accepted.
    let current = 7;
    route = (call) => {
      if (call.path === PREFLIGHT) return { status: 200, body: BOUND };
      return call.headers.get('if-match') === `W/"${current}"`
        ? { status: 200, body: upstream({ spec_revision: current + 1 }) }
        : {
            status: 409,
            body: { error: 'stale_revision', message: 'stale revision' },
          };
    };
    const { dialog, onClose, retarget } = renderDialog({
      mode: 'replace',
      upstream: upstream(),
    });
    await paste(dialog, KEY);
    await within(dialog).findByText('Key verified');

    // Another admin replaces the key; the pane's poll hands the open dialog
    // the newer upstream.
    current = 8;
    retarget({ mode: 'replace', upstream: upstream({ spec_revision: 8 }) });

    await user.click(within(dialog).getByRole('button', { name: 'Save key' }));
    const put = calls.filter((c) => c.method === 'PUT');
    expect(put).toHaveLength(1);
    expect(put[0]?.headers.get('if-match')).toBe('W/"7"');
    const alert = await within(dialog).findByRole('alert');
    expect(alert.textContent).toBe(STALE_EDITOR_MESSAGE);
    // The draft stays on the Save step; nothing toasts or closes.
    expect(currentStep(dialog)).toBe('Save');
    expect(
      within(dialog).getByRole('button', { name: 'Save key' }),
    ).toBeTruthy();
    expect(toast.error).not.toHaveBeenCalled();
    expect(toast.success).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  test('UI-R-03: replacing with a bound key clears the stored workspace, under If-Match', async () => {
    route = (call) =>
      call.path === PREFLIGHT
        ? { status: 200, body: BOUND }
        : { status: 200, body: upstream({ spec_revision: 8 }) };
    const { dialog, onClose } = renderDialog({
      mode: 'replace',
      upstream: upstream(),
    });
    expect(within(dialog).getByText('Paste the new key')).toBeTruthy();
    await paste(dialog, KEY);
    await within(dialog).findByText('Key verified');
    expect(
      within(dialog).getByText('Check what it can do, then save the key.'),
    ).toBeTruthy();
    // Replacing is already the fix: no "Replace it with…" nudge in here.
    expect(within(dialog).getByText('Estimates only')).toBeTruthy();
    expect(within(dialog).queryByText(/All workspaces key/)).toBeNull();
    expect(primaryButtons(dialog).map((b) => b.textContent)).toEqual([
      'Save key',
    ]);
    await user.click(within(dialog).getByRole('button', { name: 'Save key' }));
    const put = calls.filter((c) => c.method === 'PUT');
    expect(put).toHaveLength(1);
    expect(put[0]?.path).toBe('/admin/v1/upstreams/up-api-1/api-key');
    expect(put[0]?.headers.get('if-match')).toBe('W/"7"');
    expect(put[0]?.body).toEqual({
      api_key_value: KEY,
      clear_workspace_id: true,
    });
    expect(toast.success).toHaveBeenCalledWith('Key replaced on prod-key');
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(toast.error).not.toHaveBeenCalled();
  });

  test('UI-R-03: an org key replace carries the picked workspace', async () => {
    route = (call) =>
      call.path === PREFLIGHT
        ? {
            status: 200,
            body: carriesWorkspace(call) ? ORG_SELECTED : ORG_LIST,
          }
        : { status: 200, body: upstream({ spec_revision: 8 }) };
    const { dialog } = renderDialog({
      mode: 'replace',
      upstream: upstream({ api_key_access: ORG_ACCESS }),
    });
    await paste(dialog, KEY);
    await within(dialog).findByText('Pick a workspace');
    // The upstream's current workspace is the starting choice.
    expect(
      within(dialog).getByRole('combobox', { name: 'Workspace' }).textContent,
    ).toContain('Production');
    await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
    await within(dialog).findByText('Key verified');
    await user.click(within(dialog).getByRole('button', { name: 'Save key' }));
    const put = calls.filter((c) => c.method === 'PUT');
    expect(put[0]?.body).toEqual({ api_key_value: KEY, workspace_id: PROD.id });
  });

  test('UI-R-03: replacing a bound key with an org key asks for a workspace', async () => {
    const staging = { id: 'wrkspc_01StagingWorkspace0b0b', name: 'Staging' };
    route = (call) =>
      call.path === PREFLIGHT
        ? {
            status: 200,
            body: carriesWorkspace(call)
              ? wire({
                  verdict: 'ok',
                  keyClass: 'org_scoped',
                  workspace: { mode: 'selected', ...staging },
                  workspaceList: 'ok',
                  items: [PROD, staging],
                  usageReport: 'ok',
                })
              : wire({
                  verdict: 'needs_workspace',
                  keyClass: 'org_scoped',
                  workspaceList: 'ok',
                  items: [PROD, staging],
                  remediation: ['workspace_required'],
                }),
          }
        : { status: 200, body: upstream({ spec_revision: 8 }) };
    const { dialog } = renderDialog({
      mode: 'replace',
      upstream: upstream({
        api_key_access: {
          ...ORG_ACCESS,
          key_class: 'workspace_bound',
          workspace: { mode: 'bound', id: BOUND_ID },
        },
      }),
    });
    await paste(dialog, KEY);
    await within(dialog).findByText('Pick a workspace');
    const continueButton = within(dialog).getByRole('button', {
      name: 'Continue',
    });
    expect(continueButton).toHaveProperty('disabled', true);
    await pickWorkspace(dialog, /Staging/);
    await user.click(continueButton);
    await within(dialog).findByText('Key verified');
    expect(preflightCalls()[1]?.body).toEqual({
      api_key_value: KEY,
      workspace_id: staging.id,
    });
  });

  test('Replace promises the current key keeps working only when it does', () => {
    const working = renderDialog({
      mode: 'replace',
      upstream: upstream({ api_key_access: ORG_ACCESS }),
    });
    expect(
      within(working.dialog).getByText(
        'The current key keeps working until you save.',
      ),
    ).toBeTruthy();
    cleanup();

    for (const access of [
      null,
      { ...ORG_ACCESS, verified: false, inference: 'denied' as const },
    ]) {
      const { dialog } = renderDialog({
        mode: 'replace',
        upstream: upstream({ api_key_access: access }),
      });
      expect(
        within(dialog).getByText('Requests use the new key once you save.'),
      ).toBeTruthy();
      expect(within(dialog).queryByText(/keeps working/)).toBeNull();
      cleanup();
    }
  });
});

test('QA-WEB-4 creates Vertex specs and installs their keys separately', async () => {
  const created = upstream({ id: 'vertex-created', name: 'Vertex' });
  route = (call) => {
    if (call.path === PREFLIGHT) return { status: 200, body: BOUND };
    if (call.path === UPSTREAMS) return { status: 201, body: created };
    if (call.path === `${UPSTREAMS}/${created.id}/api-key`)
      return { status: 200, body: { ...created, spec_revision: 8 } };
    return { status: 404, body: {} };
  };

  const cloud = renderDialog({ mode: 'create' });
  await user.click(
    within(cloud.dialog).getByRole('button', { name: /Gemini/ }),
  );
  await user.click(
    within(cloud.dialog).getByRole('button', { name: /Google Cloud/ }),
  );
  // Vertex mode selection is also single-click (no Continue) and has a bordered Back button.
  expect(
    within(cloud.dialog).queryByRole('button', { name: 'Continue' }),
  ).toBeNull();
  expect(
    within(cloud.dialog).getByRole('button', { name: 'Back' }).className,
  ).toContain('border-subtle-strong');
  await user.click(
    within(cloud.dialog).getByRole('button', { name: /Cloud API key/ }),
  );
  await fillField(
    within(cloud.dialog).getByLabelText('API key'),
    'AIza-cloud-key',
  );
  await fillField(within(cloud.dialog).getByLabelText('Project ID'), 'runbear');
  await user.click(
    within(cloud.dialog).getByRole('button', { name: 'Continue' }),
  );
  await act(async () => {});
  expect(preflightCalls()[0]?.body).toEqual({
    kind: 'vertex_api_key',
    api_key_value: 'AIza-cloud-key',
    project_id: 'runbear',
    location: 'global',
  });
  await user.click(
    within(cloud.dialog).getByRole('button', { name: 'Add upstream' }),
  );
  await vi.waitFor(() => expect(cloud.onCreated).toHaveBeenCalledTimes(1));
  expect(calls.find((call) => call.path === UPSTREAMS)?.body).toEqual({
    name: 'Vertex API key',
    kind: 'vertex_api_key',
    project_id: 'runbear',
    location: 'global',
  });
  expect(keyWriteCalls()[0]?.body).toEqual({ api_key_value: 'AIza-cloud-key' });
  expect(keyWriteCalls()[0]?.headers.get('if-match')).toBe('W/"7"');
  cleanup();

  const express = renderDialog({ mode: 'create' });
  await user.click(
    within(express.dialog).getByRole('button', { name: /Gemini/ }),
  );
  await user.click(
    within(express.dialog).getByRole('button', { name: /Google Cloud/ }),
  );
  await user.click(
    within(express.dialog).getByRole('button', { name: /Express key/ }),
  );
  await fillField(
    within(express.dialog).getByLabelText('API key'),
    'AIza-express-key',
  );
  await user.click(
    within(express.dialog).getByRole('button', { name: 'Continue' }),
  );
  await act(async () => {});
  expect(preflightCalls()[1]?.body).toEqual({
    kind: 'vertex_api_key',
    api_key_value: 'AIza-express-key',
    express: true,
  });
  await user.click(
    within(express.dialog).getByRole('button', { name: 'Add upstream' }),
  );
  await vi.waitFor(() => expect(express.onCreated).toHaveBeenCalledTimes(1));
  expect(calls.filter((call) => call.path === UPSTREAMS)[1]?.body).toEqual({
    name: 'Vertex API key',
    kind: 'vertex_api_key',
    express: true,
  });
  expect(keyWriteCalls()[1]?.body).toEqual({
    api_key_value: 'AIza-express-key',
  });
  expect(localStorage.length).toBe(0);
});

test('Vertex permission copy for a forbidden preflight', async () => {
  route = (call) =>
    call.path === PREFLIGHT
      ? { status: 200, body: FORBIDDEN }
      : { status: 404, body: {} };
  const { dialog } = renderDialog({ mode: 'create' });
  await user.click(within(dialog).getByRole('button', { name: /Gemini/ }));
  await user.click(
    within(dialog).getByRole('button', { name: /Google Cloud/ }),
  );
  await user.click(
    within(dialog).getByRole('button', { name: /Cloud API key/ }),
  );
  await fillField(within(dialog).getByLabelText('API key'), 'AIza-forbidden');
  await fillField(within(dialog).getByLabelText('Project ID'), 'runbear');
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  expect(
    await within(dialog).findByText(
      /roles\/aiplatform\.user and quota-project permissions/,
    ),
  ).toBeDefined();
});

const GOOGLE_CREDENTIAL_JSON = JSON.stringify({
  type: 'authorized_user',
  client_id: 'fixture-client-id',
  client_secret: 'fixture-private-secret',
  refresh_token: 'fixture-private-refresh',
});

test('Vertex connects by creating the typed spec then installing credentials', async () => {
  const shell = upstream({
    id: 'vertex-credential-shell',
    kind: 'vertex_credential',
    vertex: {
      credential_type: 'authorized_user',
      express: false,
      location: 'global',
      project_id: 'fixture-project',
      quota_project_id: null,
    },
  });
  const installed = { ...shell, spec_revision: 8 };
  const credentialPath = `${UPSTREAMS}/${shell.id}/google-credential`;
  route = (call) => {
    if (call.path === UPSTREAMS) return { status: 201, body: shell };
    if (call.path === credentialPath && call.method === 'PUT')
      return { status: 200, body: installed };
    return { status: 404, body: {} };
  };
  const { dialog, onCreated } = renderDialog({ mode: 'create' });
  await user.click(within(dialog).getByRole('button', { name: /Gemini/ }));
  await user.click(
    within(dialog).getByRole('button', { name: /Google Cloud/ }),
  );
  await user.click(
    within(dialog).getByRole('button', { name: /Credential file/ }),
  );
  const pasteField = within(dialog).getByLabelText('Paste credential JSON');
  await pasteInto(pasteField, GOOGLE_CREDENTIAL_JSON);
  expect((pasteField as HTMLTextAreaElement).value).toBe('');
  expect(dialog.textContent).not.toContain('fixture-client-id');
  const agent = createSdkTestAgent();
  expect(
    await agent.query({ kind: 'textarea', text: 'Paste credential JSON' }),
  ).toEqual([
    expect.objectContaining({
      component: 'textarea',
      label: 'Paste credential JSON',
      actions: [],
    }),
  ]);
  expect(JSON.stringify(agent.snapshot()).includes('fixture-private-')).toBe(
    false,
  );
  await fillField(
    within(dialog).getByLabelText('Project ID'),
    'fixture-project',
  );
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  expect(
    within(dialog).getByText(
      'cc-lb checks the credential before installing it.',
    ),
  ).toBeDefined();
  await user.click(
    within(dialog).getByRole('button', { name: 'Add upstream' }),
  );
  await vi.waitFor(() => expect(onCreated).toHaveBeenCalledWith(installed));
  expect(calls.find((call) => call.path === UPSTREAMS)?.body).toEqual({
    name: 'Vertex credential',
    kind: 'vertex_credential',
    project_id: 'fixture-project',
    location: 'global',
    vertex_credential_type: 'authorized_user',
  });
  const install = calls.find((call) => call.path === credentialPath);
  expect(install?.body).toEqual({
    google_credential: GOOGLE_CREDENTIAL_JSON,
    vertex_credential_type: 'authorized_user',
  });
  expect(install?.headers.get('if-match')).toBe('W/"7"');
  expect(keyWriteCalls()).toHaveLength(0);
  expect(preflightCalls()).toHaveLength(0);
  expect(localStorage.length).toBe(0);
});

test('Vertex changes credential type through the dedicated install route', async () => {
  const existing = upstream({
    kind: 'vertex_credential',
    api_key_access: ORG_ACCESS,
    vertex: {
      credential_type: 'service_account',
      express: false,
      location: 'global',
      project_id: 'fixture-project',
      quota_project_id: null,
    },
  });
  const credentialPath = `${UPSTREAMS}/${existing.id}/google-credential`;
  route = (call) =>
    call.path === credentialPath && call.method === 'PUT'
      ? {
          status: 200,
          body: {
            ...existing,
            spec_revision: 8,
            vertex: { ...existing.vertex, credential_type: 'authorized_user' },
          },
        }
      : { status: 404, body: {} };
  const { dialog, onClose } = renderDialog({
    mode: 'replace',
    upstream: existing,
  });
  const pasteField = within(dialog).getByLabelText('Paste credential JSON');
  await pasteInto(pasteField, '{"type":"unsupported"}');
  expect(
    within(dialog).getByText('Choose a supported Google credential type.'),
  ).toBeDefined();
  expect(calls.filter((call) => call.method === 'PUT')).toHaveLength(0);
  const file = new File([GOOGLE_CREDENTIAL_JSON], 'credential.json', {
    type: 'application/json',
  });
  const picker = () =>
    within(dialog).getByLabelText<HTMLInputElement>('Credential JSON file');
  expect(
    within(dialog).getByText('Credential JSON').closest('label')?.control,
  ).toBe(picker());
  await user.upload(picker(), file);
  await within(dialog).findByText('Credential loaded: Authorized user');
  expect(picker().files?.[0]).toBe(file);
  await user.click(
    within(dialog).getByRole('button', { name: 'Discard selection' }),
  );
  expect(picker().files?.length).toBe(0);
  expect(
    within(dialog).queryByText('Credential loaded: Authorized user'),
  ).toBeNull();
  await user.upload(picker(), file);
  await within(dialog).findByText('Credential loaded: Authorized user');
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  await user.click(
    within(dialog).getByRole('button', { name: 'Save credential' }),
  );
  await vi.waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  const writes = calls.filter(
    (call) => call.method === 'PUT' || call.path === UPSTREAMS,
  );
  expect(writes).toHaveLength(1);
  expect(writes[0]?.path).toBe(credentialPath);
  expect(writes[0]?.headers.get('if-match')).toBe('W/"7"');
  expect(writes[0]?.body).toEqual({
    google_credential: GOOGLE_CREDENTIAL_JSON,
    vertex_credential_type: 'authorized_user',
  });
});

test.each(['vertex_credential', 'vertex_api_key'] as const)(
  'edits the regional target without replacing the %s credential',
  async (kind) => {
    const existing = upstream({
      kind,
      vertex: {
        credential_type:
          kind === 'vertex_credential' ? 'authorized_user' : null,
        express: false,
        location: 'global',
        project_id: 'old-project',
        quota_project_id: null,
      },
    });
    const path = `${UPSTREAMS}/${existing.id}`;
    route = (call) =>
      call.path === path && call.method === 'PUT'
        ? {
            status: 200,
            body: {
              ...existing,
              spec_revision: 8,
              vertex: {
                ...existing.vertex,
                project_id: 'new-project',
                location: 'us-central1',
              },
            },
          }
        : { status: 404, body: {} };
    const { dialog, onClose } = renderDialog({
      mode: 'replace',
      upstream: existing,
    });
    const project =
      within(dialog).getByLabelText<HTMLInputElement>('Project ID');
    const location =
      within(dialog).getByLabelText<HTMLInputElement>('Location');
    expect(project.readOnly).toBe(false);
    expect(location.readOnly).toBe(false);
    await fillField(project, 'new-project');
    await fillField(location, 'us-central1');
    await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
    await user.click(
      within(dialog).getByRole('button', { name: 'Save settings' }),
    );
    await vi.waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));

    const writes = calls.filter((call) => call.method !== 'GET');
    expect(
      writes.map(({ path, method, body, headers }) => [
        path,
        method,
        body,
        headers.get('if-match'),
      ]),
    ).toEqual([
      [
        path,
        'PUT',
        { project_id: 'new-project', location: 'us-central1' },
        'W/"7"',
      ],
    ]);
  },
);

test('creates a Vertex upstream with ordered fallback locations', async () => {
  const created = upstream({ id: 'vertex-created', name: 'Vertex' });
  route = (call) => {
    if (call.path === PREFLIGHT) return { status: 200, body: BOUND };
    if (call.path === UPSTREAMS) return { status: 201, body: created };
    return { status: 200, body: { ...created, spec_revision: 8 } };
  };
  const { dialog, onCreated } = renderDialog({ mode: 'create' });
  await user.click(within(dialog).getByRole('button', { name: /Gemini/ }));
  await user.click(
    within(dialog).getByRole('button', { name: /Google Cloud/ }),
  );
  await user.click(
    within(dialog).getByRole('button', { name: /Cloud API key/ }),
  );
  await fillField(within(dialog).getByLabelText('API key'), 'AIza-cloud-key');
  await fillField(within(dialog).getByLabelText('Project ID'), 'runbear');
  expect(
    within(dialog).getByText(/may process requests in these locations/),
  ).toBeTruthy();
  await fillField(
    within(dialog).getByLabelText('Fallback locations'),
    ' us ,eu ',
  );
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  await user.click(
    await within(dialog).findByRole('button', { name: 'Add upstream' }),
  );
  await vi.waitFor(() => expect(onCreated).toHaveBeenCalledTimes(1));
  // Preflight checks only the primary location.
  expect(preflightCalls()[0]?.body).not.toHaveProperty('fallback_locations');
  expect(calls.find((call) => call.path === UPSTREAMS)?.body).toMatchObject({
    location: 'global',
    fallback_locations: ['us', 'eu'],
  });
});

test.each([
  ['eu, us', ['eu', 'us']],
  ['', []],
] as const)(
  'saves fallback locations "%s" without touching the primary target',
  async (text, expected) => {
    const existing = upstream({
      kind: 'vertex_api_key',
      vertex: {
        credential_type: null,
        express: false,
        location: 'global',
        fallback_locations: ['us', 'eu'],
        project_id: 'fixture-project',
        quota_project_id: null,
      },
    });
    route = () => ({ status: 200, body: { ...existing, spec_revision: 8 } });
    const { dialog, onClose } = renderDialog({
      mode: 'replace',
      upstream: existing,
    });
    const field =
      within(dialog).getByLabelText<HTMLInputElement>('Fallback locations');
    expect(field.value).toBe('us, eu');
    await fillField(field, text);
    await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
    await user.click(
      within(dialog).getByRole('button', { name: 'Save settings' }),
    );
    await vi.waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(
      calls.filter((call) => call.method !== 'GET').map((call) => call.body),
    ).toEqual([{ fallback_locations: expected }]);
  },
);

test('a custom base URL disables adding Vertex fallback locations', () => {
  const { dialog } = renderDialog({
    mode: 'replace',
    upstream: upstream({
      kind: 'vertex_api_key',
      base_url: 'https://vertex.example.test/',
      vertex: {
        credential_type: null,
        express: false,
        location: 'global',
        project_id: 'fixture-project',
        quota_project_id: null,
      },
    }),
  });
  expect(
    within(dialog).getByLabelText<HTMLInputElement>('Fallback locations')
      .disabled,
  ).toBe(true);
});

test.each(['vertex_credential', 'vertex_api_key'] as const)(
  'changing a Vertex target and %s credential probes only the replacement and retries only its install',
  async (kind) => {
    const isCredential = kind === 'vertex_credential';
    const existing = upstream({
      kind,
      vertex: {
        credential_type: isCredential ? 'service_account' : null,
        express: false,
        location: 'global',
        project_id: 'fixture-project',
        quota_project_id: null,
      },
    });
    const updated = {
      ...existing,
      spec_revision: 8,
      vertex: { ...existing.vertex, location: 'us-central1' },
    };
    const specPath = `${UPSTREAMS}/${existing.id}`;
    const credentialPath = `${specPath}/${isCredential ? 'google-credential' : 'api-key'}`;
    let installs = 0;
    route = (call) => {
      if (call.path === PREFLIGHT) return { status: 200, body: BOUND };
      if (call.method === 'PUT' && call.path === specPath) {
        // A stored credential for the old target cannot validate the new one.
        return (call.body as { skip_preflight?: boolean }).skip_preflight ===
          true
          ? { status: 200, body: updated }
          : {
              status: 422,
              body: { message: 'Stored credential denied the new target' },
            };
      }
      if (call.method === 'PUT' && call.path === credentialPath) {
        if (++installs === 1)
          return { status: 422, body: { message: 'Credential rejected' } };
        return { status: 200, body: { ...updated, spec_revision: 9 } };
      }
      return { status: 404, body: {} };
    };
    const { dialog, onClose } = renderDialog({
      mode: 'replace',
      upstream: existing,
    });
    await fillField(within(dialog).getByLabelText('Location'), 'us-central1');
    if (isCredential) {
      await pasteInto(
        within(dialog).getByLabelText('Paste credential JSON'),
        GOOGLE_CREDENTIAL_JSON,
      );
    } else {
      await fillField(
        within(dialog).getByLabelText('API key'),
        'AIza-replacement-key',
      );
    }
    await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
    await user.click(
      await within(dialog).findByRole('button', { name: 'Save changes' }),
    );
    await within(dialog).findByText(
      `Settings saved. The ${isCredential ? 'credential' : 'key'} replacement could not be confirmed.`,
    );
    expect(within(dialog).getByRole('alert').textContent).toContain(
      'Credential rejected',
    );
    expect(onClose).not.toHaveBeenCalled();
    await user.click(
      within(dialog).getByRole('button', {
        name: isCredential ? 'Save credential' : 'Save key',
      }),
    );
    await vi.waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));

    const writes = calls.filter((call) => call.method === 'PUT');
    expect(
      writes.map(({ path, body, headers }) => [
        path,
        body,
        headers.get('if-match'),
      ]),
    ).toEqual([
      [specPath, { location: 'us-central1', skip_preflight: true }, 'W/"7"'],
      ...[1, 2].map(() => [
        credentialPath,
        isCredential
          ? {
              google_credential: GOOGLE_CREDENTIAL_JSON,
              vertex_credential_type: 'authorized_user',
            }
          : { api_key_value: 'AIza-replacement-key' },
        'W/"8"',
      ]),
    ]);
  },
);

test('QA-WEB-8 rejects credential JSON in the Vertex API-key field', async () => {
  const before = calls.length;
  const { dialog } = renderDialog({ mode: 'create' });
  await user.click(within(dialog).getByRole('button', { name: /Gemini/ }));
  await user.click(
    within(dialog).getByRole('button', { name: /Google Cloud/ }),
  );
  await user.click(
    within(dialog).getByRole('button', { name: /Cloud API key/ }),
  );
  await fillField(
    within(dialog).getByLabelText('API key'),
    '{"type":"authorized_user"}',
  );
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  expect(
    within(dialog).getByText('Use a Vertex API key, not credential JSON.'),
  ).toBeDefined();
  expect(calls.length).toBe(before);
});

test('Replace keeps Custom Endpoint collapsed for default xAI URL with or without trailing slash', () => {
  for (const base_url of [null, 'https://api.x.ai', 'https://api.x.ai/']) {
    const { dialog } = renderDialog({
      mode: 'replace',
      upstream: upstream({
        kind: 'xai_api_key',
        base_url,
        api_key_access: { ...ORG_ACCESS, provider: 'xai' },
      }),
    });
    expect(
      (within(dialog).getByLabelText(/^API key/) as HTMLInputElement).value,
    ).toBe('');
    expect(within(dialog).queryByLabelText('Base URL')).toBeNull();
    expect(dialog.textContent).toContain(
      `Requests and checks use ${base_url ?? 'https://api.x.ai/'}.`,
    );
    cleanup();
  }

  const custom = renderDialog({
    mode: 'replace',
    upstream: upstream({
      kind: 'xai_api_key',
      base_url: 'https://custom.x.ai/proxy',
      api_key_access: { ...ORG_ACCESS, provider: 'xai' },
    }),
  });
  expect(custom.dialog.textContent).toContain(
    'Requests and checks use https://custom.x.ai/proxy.',
  );
  expect(within(custom.dialog).queryByLabelText('Base URL')).toBeNull();
  cleanup();
});

test('shows backend detail caption when xAI key_forbidden preflight returns detail', async () => {
  route = (call) => {
    if (call.method === 'POST' && call.path === PREFLIGHT) {
      return {
        status: 200,
        body: {
          ...wire({
            verdict: 'rejected',
            keyClass: 'workspace_bound',
            inference: 'denied',
            remediation: ['key_forbidden'],
          }),
          detail: 'no compatible text model available to verify inference',
        },
      };
    }
    return { status: 404, body: { error: 'unexpected' } };
  };

  const { dialog } = renderDialog({ mode: 'create' });
  await user.click(within(dialog).getByRole('button', { name: /xAI/ }));
  await user.click(within(dialog).getByRole('button', { name: /API key/ }));

  const input = within(dialog).getByLabelText(/^API key/);
  await fillField(input, 'xai-test-key-value-123456');
  await user.click(within(dialog).getByRole('button', { name: 'Check key' }));

  const alert = await within(dialog).findByRole('alert');
  expect(alert.textContent).toContain(
    'Valid xAI (Grok) key, but the provider denied the check.',
  );
  expect(alert.textContent).toContain(
    'no compatible text model available to verify inference',
  );
  cleanup();
});

test('a Muse subscription key passes the check but is marked Muse Code only', async () => {
  route = (call) =>
    call.path === PREFLIGHT
      ? {
          status: 200,
          body: wire({
            verdict: 'ok',
            keyClass: 'unknown',
            inference: 'subscription_only',
          }),
        }
      : { status: 404, body: {} };
  const { dialog } = renderDialog({ mode: 'create' });
  await user.click(within(dialog).getByRole('button', { name: /Muse/ }));
  await user.click(within(dialog).getByRole('button', { name: /API key/ }));
  await paste(dialog, 'LLM_1_test');
  await within(dialog).findByText('Muse (Meta) key verified');
  expect(within(dialog).getByText('Muse Code only')).toBeDefined();
  expect(within(dialog).getByText('Subscription key')).toBeDefined();
  expect(within(dialog).queryByText('Key not verified')).toBeNull();
});

test('media-only xAI ok/unverified preflight shows Key not verified with backend detail without forcing skip_preflight', async () => {
  route = (call) => {
    if (call.method === 'POST' && call.path === PREFLIGHT) {
      return {
        status: 200,
        body: {
          ...wire({
            verdict: 'ok',
            keyClass: 'workspace_bound',
            inference: 'unverified',
            remediation: [],
          }),
          detail: 'no compatible text model available to verify inference',
        },
      };
    }
    if (call.method === 'POST' && call.path === UPSTREAMS) {
      return { status: 201, body: upstream({ kind: 'xai_api_key' }) };
    }
    if (call.method === 'PUT' && call.path.endsWith('/api-key')) {
      return {
        status: 200,
        body: upstream({
          kind: 'xai_api_key',
          name: 'xAI (Grok) API key',
          api_key_access: {
            ...ORG_ACCESS,
            provider: 'xai',
            verified: false,
            inference: 'unverified',
          },
        }),
      };
    }
    return { status: 404, body: { error: 'unexpected' } };
  };

  const { dialog } = renderDialog({ mode: 'create' });
  await user.click(within(dialog).getByRole('button', { name: /xAI/ }));
  await user.click(within(dialog).getByRole('button', { name: /API key/ }));

  const input = within(dialog).getByLabelText(/^API key/);
  await fillField(input, 'xai-media-only-key-123456');
  await user.click(within(dialog).getByRole('button', { name: 'Check key' }));

  await within(dialog).findByRole('heading', { name: 'Key not verified' });
  expect(
    within(dialog).queryByRole('heading', { name: 'xAI (Grok) key verified' }),
  ).toBeNull();
  expect(within(dialog).getByRole('alert').textContent).toContain(
    'no compatible text model available to verify inference',
  );

  await user.click(
    within(dialog).getByRole('button', { name: 'Add upstream' }),
  );
  await vi.waitFor(() => {
    const saveCall = keyWriteCalls()[0];
    expect(saveCall).toBeDefined();
    expect(
      (saveCall?.body as Record<string, unknown> | undefined)?.skip_preflight,
    ).toBeUndefined();
  });
  cleanup();
});

test('bordered Back button is present on API-key guide, WIF, and Vertex mode/input steps', async () => {
  // Anthropic API-key guide step has bordered Back
  const { dialog } = await openApiKeyStep();
  await user.click(
    within(dialog).getByRole('button', { name: /Don't have a key/i }),
  );
  const guideBack = within(dialog).getByRole('button', { name: 'Back' });
  expect(guideBack.className).toContain('border-subtle-strong');
  await user.click(guideBack);
  expect(currentStep(dialog)).toBe('Connect');

  // WIF step has bordered Back
  await user.click(
    within(dialog).getByRole('button', { name: /Workload identity \(WIF\)/ }),
  );
  const wifBack = within(dialog).getByRole('button', { name: 'Back' });
  expect(wifBack.className).toContain('border-subtle-strong');
  await user.click(wifBack);
  expect(currentStep(dialog)).toBe('Connect');

  // Return to Provider -> Gemini -> Google Cloud -> Express -> Back chain
  await user.click(within(dialog).getByRole('button', { name: 'Back' }));
  await user.click(within(dialog).getByRole('button', { name: /Gemini/ }));
  await user.click(
    within(dialog).getByRole('button', { name: /Google Cloud/ }),
  );
  const modeBack = within(dialog).getByRole('button', { name: 'Back' });
  expect(modeBack.className).toContain('border-subtle-strong');
  await user.click(within(dialog).getByRole('button', { name: /Express key/ }));
  const inputBack = within(dialog).getByRole('button', { name: 'Back' });
  expect(inputBack.className).toContain('border-subtle-strong');
  await user.click(inputBack);
  expect(within(dialog).getByText('Connect Google Cloud')).toBeDefined();
  cleanup();
});

test('Manual 2-step WIF connect flow submits single POST with identity_id and verify-on-submit (no separate preflight button)', async () => {
  const createdBodies: Record<string, unknown>[] = [];
  let preflightCalled = false;
  const fetchMock = vi.fn(
    async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input.toString();
      const body =
        typeof init?.body === 'string'
          ? (JSON.parse(init.body) as Record<string, unknown>)
          : {};
      if (url.endsWith('/admin/v1/upstreams/catalog')) {
        return new Response(
          JSON.stringify({
            wif_runtime: {
              enabled: true,
              file_roots_configured: false,
              k8s_token_request_enabled: true,
              cloud_metadata_enabled: false,
              spiffe_socket_enabled: false,
              preflight_supported: true,
              identities: [
                {
                  id: 'k8s-prod',
                  label: 'Cluster SA',
                  kind: 'k8s_token_request',
                  target_summary: 'ns: cc-lb · sa: proxy',
                  available: true,
                  allowed_providers: ['anthropic'],
                  compatible_providers: ['anthropic'],
                  supports_google_direct: false,
                  issuer_url:
                    'https://oidc.eks.us-east-1.amazonaws.com/id/DEMO',
                  upstream_count: 0,
                },
              ],
            },
            kinds: [],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/admin/v1/upstreams/wif/inspect-stage1')) {
        return new Response(
          JSON.stringify({
            identity_id: 'k8s-prod',
            provider: 'anthropic',
            exchange_kind: 'anthropic_rfc7523',
            compatible: true,
            console_url: 'https://platform.claude.com/keys/workload-identity',
            console_label: 'Open Claude Console',
            probe_ok: true,
            issuer_reachability: 'public',
            requires_custom_audience: false,
            warnings: [],
            registration_steps: [
              {
                title: 'Step 1 · Issuer (Kubernetes)',
                action: 'Click Connect workload → Kubernetes',
                fields: [
                  {
                    label: 'Cluster issuer URL',
                    value: 'https://oidc.eks.us-east-1.amazonaws.com/id/DEMO',
                    copyable: true,
                  },
                ],
                cli_expanded_by_default: false,
              },
            ],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/admin/v1/upstreams/wif/preflight')) {
        preflightCalled = true;
        return new Response(JSON.stringify({}), { status: 500 });
      }
      if (url.endsWith('/admin/v1/upstreams') && init?.method === 'POST') {
        createdBodies.push(body);
        return new Response(
          JSON.stringify({
            id: 'u-wif-1',
            name: body.name ?? 'Anthropic WIF',
            kind: 'anthropic_api_key',
            credential_mode: 'wif',
            enabled: true,
            base_url: null,
            wif_config: body.wif_config,
            warmup_enabled: false,
            warmup_dialect_plugin: null,
            spec_revision: 1,
            status: {
              last_apply_error: null,
              last_apply_at_unix_secs: null,
              last_warmup_at_unix_secs: null,
            },
          }),
          { status: 201, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({}), { status: 404 });
    },
  );
  vi.stubGlobal('fetch', fetchMock);

  const onCreated = vi.fn();
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  render(
    <QueryClientProvider client={qc}>
      <UpstreamConnectDialog
        target={{
          mode: 'create',
          initialWifIdentityId: 'k8s-prod',
          initialProvider: 'anthropic',
        }}
        onClose={() => {}}
        onCreated={onCreated}
      />
    </QueryClientProvider>,
  );

  const dialog = await screen.findByRole('dialog');
  await within(dialog).findByRole('heading', {
    name: 'Connect Anthropic WIF',
  });
  await user.click(within(dialog).getByRole('radio', { name: 'Manual' }));
  await within(dialog).findByRole('heading', {
    name: 'Connect Anthropic WIF',
  });
  await within(dialog).findByText('Step 1 · Issuer (Kubernetes)');
  expect(within(dialog).queryByTestId('wif-wizard-next')).toBeNull();
  expect(within(dialog).queryByTestId('wif-verify-btn')).toBeNull();

  await fillField(
    within(dialog).getByLabelText('Federation rule ID'),
    'fdrl_01',
  );
  await fillField(within(dialog).getByLabelText('Organization ID'), 'org_01');
  await fillField(
    within(dialog).getByLabelText('Service account ID'),
    'svac_01',
  );

  await user.click(within(dialog).getByTestId('wif-connect-submit'));

  await vi.waitFor(() => {
    expect(onCreated).toHaveBeenCalledTimes(1);
  });
  expect(preflightCalled).toBe(false);
  expect(createdBodies[0]?.skip_preflight).toBe(false);
  expect(createdBodies[0]?.allow_unverified).toBe(false);
  expect(onCreated.mock.calls[0]?.[0]?.wif_config?.identity_id).toBe(
    'k8s-prod',
  );
  cleanup();
});

test('switching Google exchange from google_sts to google_direct_metadata re-aligns identityId to compatible gcp_metadata identity', async () => {
  const preflightBodies: Record<string, unknown>[] = [];
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input.toString();
      const body =
        typeof init?.body === 'string'
          ? (JSON.parse(init.body) as Record<string, unknown>)
          : {};
      if (url.endsWith('/admin/v1/upstreams/catalog')) {
        return new Response(
          JSON.stringify({
            wif_runtime: {
              enabled: true,
              file_roots_configured: false,
              k8s_token_request_enabled: false,
              cloud_metadata_enabled: true,
              spiffe_socket_enabled: false,
              preflight_supported: true,
              identities: [
                {
                  id: 'aws-ec2',
                  label: 'AWS EC2 Role',
                  kind: 'aws_sts',
                  target_summary: 'AWS STS (us-east-1)',
                  available: true,
                  allowed_providers: [],
                  compatible_providers: ['gemini', 'vertex'],
                  supports_google_direct: false,
                  upstream_count: 0,
                },
                {
                  id: 'gke-main',
                  label: 'GKE Metadata',
                  kind: 'gcp_metadata',
                  target_summary: 'metadata default SA',
                  available: true,
                  allowed_providers: [],
                  compatible_providers: [
                    'anthropic',
                    'openai',
                    'gemini',
                    'vertex',
                  ],
                  supports_google_direct: true,
                  upstream_count: 0,
                },
              ],
            },
            kinds: [],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/admin/v1/upstreams/wif/inspect-stage1')) {
        return new Response(
          JSON.stringify({
            identity_id: body.identity_id ?? 'gke-main',
            provider: 'vertex',
            exchange_kind: body.exchange_kind ?? 'google_sts',
            compatible: true,
            console_url:
              'https://console.cloud.google.com/iam-admin/workload-identity-pools',
            console_label: 'Open Google Cloud Console',
            probe_ok: true,
            issuer_reachability: 'public',
            requires_custom_audience: false,
            warnings: [],
            registration_steps: [
              {
                title: 'Step 1',
                action: 'Configure access',
                fields: [],
                cli_expanded_by_default: false,
              },
            ],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/admin/v1/upstreams') && init?.method === 'POST') {
        preflightBodies.push(body);
        return new Response(
          JSON.stringify({
            error: 'wif_preflight_failed',
            detail: 'Probe check reached',
          }),
          { status: 400, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/admin/v1/upstreams/wif/preflight')) {
        preflightBodies.push(body);
        return new Response(
          JSON.stringify({
            verdict: 'ok',
            detail: 'All 3 WIF verification stages succeeded',
            checked_at: 1700000000,
            stages: {
              stage1: { status: 'passed', detail: 'OK' },
              stage2: { status: 'passed', detail: 'OK' },
              stage3: { status: 'passed', detail: 'OK' },
            },
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({}), { status: 404 });
    }),
  );

  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  render(
    <QueryClientProvider client={qc}>
      <UpstreamConnectDialog
        target={{
          mode: 'create',
          initialWifIdentityId: 'aws-ec2',
          initialProvider: 'gemini',
        }}
        onClose={() => {}}
        onCreated={() => {}}
      />
    </QueryClientProvider>,
  );

  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('radio', { name: 'Manual' }));
  await within(dialog).findByRole('heading', {
    name: 'Connect Vertex AI WIF',
  });

  // Wait for initial `aws-ec2` identity to finish settling before switching.
  await within(dialog).findByText('Using');
  await vi.waitFor(() => {
    expect(
      within(dialog).getByRole('combobox', { name: 'Workload identity' })
        .textContent,
    ).toContain('aws-ec2');
  });

  // Switch Google exchange to Direct metadata: identityId must automatically
  // re-align from incompatible `aws-ec2` to compatible `gke-main`.
  const exchangeTrigger = within(dialog).getByRole('combobox', {
    name: 'Google exchange',
  });
  await user.click(exchangeTrigger);
  const directOption = await screen.findByRole('option', {
    name: 'GCP Metadata direct access token',
  });
  await user.click(directOption);

  // Single compatible identity (`gke-main`) hides the Workload identity dropdown.
  await vi.waitFor(() => {
    expect(
      within(dialog).queryByRole('combobox', { name: 'Workload identity' }),
    ).toBeNull();
  });

  await within(dialog).findByLabelText('Project ID');
  await fillField(within(dialog).getByLabelText('Project ID'), 'demo-proj-1');

  await user.click(within(dialog).getByTestId('wif-connect-submit'));
  await vi.waitFor(() => {
    expect(preflightBodies.length).toBeGreaterThan(0);
  });

  expect(preflightBodies.at(-1)?.wif_config).toEqual({
    version: 1,
    identity_id: 'gke-main',
    exchange: {
      kind: 'google_direct_metadata',
      scopes: ['https://www.googleapis.com/auth/cloud-platform'],
    },
  });
  cleanup();
});

test('split admin deployment (preflight_supported: false) skips live verification and submits skip_preflight: true', async () => {
  const createdBodies: Record<string, unknown>[] = [];
  let preflightCalled = false;
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input.toString();
      const body =
        typeof init?.body === 'string'
          ? (JSON.parse(init.body) as Record<string, unknown>)
          : {};
      if (url.endsWith('/admin/v1/upstreams/catalog')) {
        return new Response(
          JSON.stringify({
            wif_runtime: {
              enabled: true,
              file_roots_configured: false,
              k8s_token_request_enabled: true,
              cloud_metadata_enabled: false,
              spiffe_socket_enabled: false,
              preflight_supported: false,
              identities: [
                {
                  id: 'k8s-prod',
                  label: 'Kubernetes TokenRequest',
                  kind: 'k8s_token_request',
                  target_summary: 'sa: cc-lb',
                  available: true,
                  allowed_providers: [],
                  compatible_providers: ['anthropic', 'openai', 'vertex'],
                  supports_google_direct: false,
                  issuer_url: 'https://k8s.example.com',
                  jwks_public_hint: true,
                  upstream_count: 0,
                },
              ],
            },
            kinds: [],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/admin/v1/upstreams/wif/inspect-stage1')) {
        return new Response(
          JSON.stringify({
            identity_id: 'k8s-prod',
            provider: 'anthropic',
            exchange_kind: 'anthropic_rfc7523',
            compatible: true,
            incompatibility_reason: null,
            recommended_alternative: null,
            console_url: 'https://platform.claude.com/keys/workload-identity',
            console_label: 'Open Claude Console',
            probe_ok: false,
            probe_error: 'split admin mode',
            issuer_reachability: 'public',
            claims: null,
            default_audience: 'https://api.anthropic.com',
            requires_custom_audience: false,
            warnings: [],
            registration_steps: [
              {
                title: 'Step 1 · Issuer (Kubernetes)',
                action: 'Copy issuer',
                fields: [],
                note: null,
                cli_label: null,
                cli_command: null,
                cli_expanded_by_default: false,
              },
            ],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/admin/v1/upstreams/wif/preflight')) {
        preflightCalled = true;
        return new Response(JSON.stringify({}), { status: 500 });
      }
      if (url.endsWith('/admin/v1/upstreams') && init?.method === 'POST') {
        createdBodies.push(body);
        return new Response(
          JSON.stringify({
            id: 'up-split-1',
            name: 'Anthropic WIF',
            kind: 'anthropic_api_key',
            credential_mode: 'wif',
            enabled: true,
            warmup_enabled: true,
            revision: 1,
            spec_revision: 1,
            wif_config: body.wif_config,
            oauth_credentials_present: false,
            created_at: 1700000000,
            updated_at: 1700000000,
          }),
          { status: 201, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({}), { status: 404 });
    }),
  );

  const onCreated = vi.fn();
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  render(
    <QueryClientProvider client={qc}>
      <UpstreamConnectDialog
        target={{
          mode: 'create',
          initialWifIdentityId: 'k8s-prod',
          initialProvider: 'anthropic',
        }}
        onClose={() => {}}
        onCreated={onCreated}
      />
    </QueryClientProvider>,
  );

  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('radio', { name: 'Manual' }));
  await within(dialog).findByText('Step 1 · Issuer (Kubernetes)');
  expect(within(dialog).queryByTestId('wif-wizard-next')).toBeNull();
  expect(within(dialog).queryByTestId('wif-verify-btn')).toBeNull();
  expect(
    within(dialog).getByText(/Live 3-stage verification is unavailable/),
  ).toBeTruthy();

  // Attempting to submit before required Stage 2 IDs are filled surfaces validation error.
  await user.click(within(dialog).getByTestId('wif-connect-submit'));
  await within(dialog).findByRole('alert');

  await fillField(
    within(dialog).getByLabelText('Federation rule ID'),
    'fdrl_split_01',
  );
  await fillField(
    within(dialog).getByLabelText('Organization ID'),
    'org_split_01',
  );
  await fillField(
    within(dialog).getByLabelText('Service account ID'),
    'svac_split_01',
  );

  await user.click(within(dialog).getByTestId('wif-connect-submit'));

  await vi.waitFor(() => {
    expect(onCreated).toHaveBeenCalledTimes(1);
  });
  expect(preflightCalled).toBe(false);
  expect(createdBodies[0]?.skip_preflight).toBe(true);
  cleanup();
});

test('Switch to WIF (wif-replace) for Vertex sends flat preflight DTO, preserves quota_project_id, keeps single primary CTA, and submits with locked revision', async () => {
  const preflightBodies: Array<Record<string, unknown>> = [];
  const putRequests: Array<{
    headers: Headers;
    body: Record<string, unknown>;
  }> = [];
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const body =
        typeof init?.body === 'string'
          ? (JSON.parse(init.body) as Record<string, unknown>)
          : {};
      if (url.endsWith('/admin/v1/upstreams/catalog')) {
        return new Response(
          JSON.stringify({
            kinds: [],
            wif_runtime: {
              enabled: true,
              preflight_supported: true,
              identities: [
                {
                  id: 'gke-runbear-local-metadata',
                  label: 'GKE Metadata',
                  kind: 'gcp_metadata',
                  allowed_providers: [],
                  compatible_providers: ['vertex', 'gemini'],
                  fixed_audience: null,
                  issuer_reachability: 'public',
                  target_summary: 'default service account',
                  supports_google_direct: true,
                },
              ],
            },
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/admin/v1/upstreams/wif/preflight')) {
        preflightBodies.push(body);
        return new Response(
          JSON.stringify({
            verdict: 'ok',
            detail: 'All 3 WIF verification stages succeeded',
            checked_at: 1700000000,
            stages: {
              stage1: { status: 'passed', detail: 'Stage 1 ok', summary: null },
              stage2: { status: 'passed', detail: 'Stage 2 ok', summary: null },
              stage3: { status: 'passed', detail: 'Stage 3 ok', summary: null },
            },
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (
        url.endsWith('/admin/v1/upstreams/u-vertex-1/wif-credential') &&
        init?.method === 'PUT'
      ) {
        putRequests.push({ headers: new Headers(init.headers), body });
        return new Response(
          JSON.stringify(
            upstream({
              id: 'u-vertex-1',
              name: 'runbear0001@gmail.com · Vertex',
              kind: 'vertex_credential',
              credential_mode: 'wif',
              spec_revision: 4,
              vertex: {
                project_id: 'project-9860b797-ff6a-42bc-bcc',
                location: 'global',
                api_version: 'v1beta1',
                express: false,
                credential_type: null,
                quota_project_id: 'project-9860b797-ff6a-42bc-bcc',
              },
              wif_config: body.wif_config as Upstream['wif_config'],
            }),
          ),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({}), { status: 404 });
    }),
  );

  const onClose = vi.fn();
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  const baseUpstream = upstream({
    id: 'u-vertex-1',
    name: 'runbear0001@gmail.com · Vertex',
    kind: 'vertex_credential',
    credential_mode: 'stored_secret',
    spec_revision: 3,
    vertex: {
      project_id: 'project-9860b797-ff6a-42bc-bcc',
      location: 'global',
      api_version: 'v1beta1',
      express: false,
      credential_type: 'service_account',
      quota_project_id: 'existing-billing-qp',
    },
  });

  render(
    <QueryClientProvider client={qc}>
      <UpstreamConnectDialog
        target={{ mode: 'wif-replace', upstream: baseUpstream }}
        onClose={onClose}
        onCreated={() => {}}
      />
    </QueryClientProvider>,
  );

  const dialog = await screen.findByRole('dialog');
  await user.click(
    await within(dialog).findByRole('radio', { name: 'Manual' }),
  );
  // Catalog hydration switches from STS to direct metadata, replacing the quota input.
  await vi.waitFor(() => {
    expect(
      within(dialog).getByRole('combobox', { name: 'Google exchange' })
        .textContent,
    ).toContain('GCP Metadata direct access token');
  });
  await fillField(within(dialog).getByLabelText('Fallback locations'), 'us');
  const quotaInput = within(dialog).getByRole('textbox', {
    name: 'Quota project ID',
  });
  expect(quotaInput).toHaveProperty('value', 'existing-billing-qp');
  // Single compatible identity hides the selector inside wif-replace too.
  expect(
    within(dialog).queryByRole('combobox', { name: 'Workload identity' }),
  ).toBeNull();
  expect(within(dialog).queryByTestId('wif-verify-btn')).toBeNull();

  const submitBtn = within(dialog).getByTestId('wif-connect-submit');
  expect(submitBtn.className).toContain('bg-accent');

  await fillField(quotaInput, 'project-9860b797-ff6a-42bc-bcc');
  await user.click(submitBtn);
  await vi.waitFor(() => {
    expect(onClose).toHaveBeenCalledTimes(1);
  });
  expect(preflightBodies).toHaveLength(0);
  expect(putRequests).toHaveLength(1);
  expect(putRequests[0]?.headers.get('if-match')).toBe('W/"3"');
  expect(putRequests[0]?.body).toEqual({
    wif_config: {
      version: 1,
      identity_id: 'gke-runbear-local-metadata',
      exchange: {
        kind: 'google_direct_metadata',
        quota_project_id: 'project-9860b797-ff6a-42bc-bcc',
        scopes: ['https://www.googleapis.com/auth/cloud-platform'],
      },
    },
    fallback_locations: ['us'],
    skip_preflight: false,
    allow_unverified: false,
  });
  cleanup();
});

test('With AI agent mode hides single-identity dropdown, shows org:admin toggle only for Anthropic, and collapses valid JSON paste into parsed bar', async () => {
  const createdBodies: Record<string, unknown>[] = [];
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const body =
        typeof init?.body === 'string'
          ? (JSON.parse(init.body) as Record<string, unknown>)
          : {};
      if (url.endsWith('/admin/v1/upstreams/catalog')) {
        return new Response(
          JSON.stringify({
            kinds: [],
            wif_runtime: {
              enabled: true,
              file_roots_configured: false,
              k8s_token_request_enabled: false,
              cloud_metadata_enabled: true,
              spiffe_socket_enabled: false,
              preflight_supported: true,
              identities: [
                {
                  id: 'gke-main',
                  label: 'GKE Metadata',
                  kind: 'gcp_metadata',
                  target_summary: 'default sa',
                  available: true,
                  allowed_providers: [],
                  compatible_providers: ['anthropic', 'openai', 'vertex'],
                  supports_google_direct: true,
                  issuer_url: 'https://accounts.google.com',
                  jwks_public_hint: true,
                  upstream_count: 0,
                },
              ],
            },
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/admin/v1/upstreams/wif/inspect-stage1')) {
        return new Response(
          JSON.stringify({
            identity_id: 'gke-main',
            provider: body.provider,
            exchange_kind: body.exchange_kind ?? 'anthropic_rfc7523',
            compatible: true,
            console_url: 'https://platform.claude.com/keys/workload-identity',
            console_label: 'Open Console',
            probe_ok: true,
            issuer_reachability: 'public',
            claims: {
              iss: 'https://accounts.google.com',
              sub: '115578305323101920801',
            },
            default_audience: 'https://api.anthropic.com',
            requires_custom_audience: false,
            warnings: [],
            registration_steps: [],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/admin/v1/upstreams') && init?.method === 'POST') {
        createdBodies.push(body);
        return new Response(
          JSON.stringify(
            upstream({
              id: 'u-ai-1',
              name: String(body.name ?? 'Anthropic WIF'),
              kind: 'anthropic_api_key',
              credential_mode: 'wif',
              wif_config: body.wif_config as Upstream['wif_config'],
            }),
          ),
          { status: 201, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({}), { status: 404 });
    }),
  );

  const onCreated = vi.fn();
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  const { unmount } = render(
    <QueryClientProvider client={qc}>
      <UpstreamConnectDialog
        target={{
          mode: 'create',
          initialWifIdentityId: 'gke-main',
          initialProvider: 'anthropic',
        }}
        onClose={() => {}}
        onCreated={onCreated}
      />
    </QueryClientProvider>,
  );

  const dialog = await screen.findByRole('dialog');
  await within(dialog).findByTestId('wif-copy-prompt');
  expect(within(dialog).queryByText('Prompt options')).toBeNull();
  expect(
    within(dialog).queryByRole('combobox', { name: 'Workload identity' }),
  ).toBeNull();
  expect(
    within(dialog).getByText('Include org:admin for reported usage'),
  ).toBeTruthy();

  const handoff =
    within(dialog).getByLabelText<HTMLTextAreaElement>('Agent handoff JSON');
  const syntheticCredential = 'synthetic-wif-credential';
  const invalidHandoff = JSON.stringify({ schema: syntheticCredential });
  await pasteInto(handoff, invalidHandoff);
  expect(handoff.value).toBe(invalidHandoff);
  expect(
    within(dialog).getByText(`Unsupported schema: ${syntheticCredential}`),
  ).toBeDefined();
  const agent = createSdkTestAgent();
  const [handoffControl] = await agent.query({
    kind: 'textarea',
    text: 'Agent handoff JSON',
  });
  expect(handoffControl?.value === '[redacted]').toBe(true);
  expect(JSON.stringify(agent.snapshot()).includes(syntheticCredential)).toBe(
    false,
  );

  await user.clear(handoff);
  await pasteInto(
    handoff,
    JSON.stringify({
      schema: 'cc-lb.wif.handoff.v1',
      provider: 'anthropic',
      exchange_kind: 'anthropic_rfc7523',
      identity_id: 'gke-main',
      federation_rule_id: 'fdrl_ai_001',
      organization_id: 'd816d349-7981-4b71-b6be-f28de13682ea',
      service_account_id: 'svac_ai_001',
      workspace_id: 'wrkspc_01abc',
    }),
  );

  const parsedBar = await within(dialog).findByTestId('wif-parsed-bar');
  expect(parsedBar.textContent).toContain('fdrl_ai_001');
  expect(parsedBar.textContent).toContain('svac_ai_001');

  await user.click(within(dialog).getByTestId('wif-connect-submit'));
  await vi.waitFor(() => {
    expect(onCreated).toHaveBeenCalledTimes(1);
  });
  expect(createdBodies[0]?.skip_preflight).toBe(false);
  expect(createdBodies[0]?.allow_unverified).toBe(false);
  unmount();

  // OpenAI must not show the Anthropic org:admin toggle.
  render(
    <QueryClientProvider client={qc}>
      <UpstreamConnectDialog
        target={{
          mode: 'create',
          initialWifIdentityId: 'gke-main',
          initialProvider: 'openai',
        }}
        onClose={() => {}}
        onCreated={() => {}}
      />
    </QueryClientProvider>,
  );
  const openaiDialog = await screen.findByRole('dialog');
  await within(openaiDialog).findByTestId('wif-copy-prompt');
  expect(
    within(openaiDialog).queryByText('Include org:admin for reported usage'),
  ).toBeNull();
  cleanup();
});

test('Verify-on-submit handles 409 name conflict, 400 stage failure, and 422 unverified pause-once arm/reset', async () => {
  const attempts: Array<Record<string, unknown>> = [];
  let responseMode: 'conflict' | 'stage_fail' | 'unverified' | 'ok' =
    'conflict';
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const body =
        typeof init?.body === 'string'
          ? (JSON.parse(init.body) as Record<string, unknown>)
          : {};
      if (url.endsWith('/admin/v1/upstreams/catalog')) {
        return new Response(
          JSON.stringify({
            kinds: [],
            wif_runtime: {
              enabled: true,
              file_roots_configured: false,
              k8s_token_request_enabled: false,
              cloud_metadata_enabled: true,
              spiffe_socket_enabled: false,
              preflight_supported: true,
              identities: [
                {
                  id: 'gke-main',
                  label: 'GKE Metadata',
                  kind: 'gcp_metadata',
                  target_summary: 'default sa',
                  available: true,
                  allowed_providers: [],
                  compatible_providers: ['anthropic'],
                  supports_google_direct: false,
                  issuer_url: 'https://accounts.google.com',
                  jwks_public_hint: true,
                  upstream_count: 0,
                },
              ],
            },
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/admin/v1/upstreams/wif/inspect-stage1')) {
        return new Response(
          JSON.stringify({
            identity_id: 'gke-main',
            provider: 'anthropic',
            exchange_kind: 'anthropic_rfc7523',
            compatible: true,
            console_url: 'https://platform.claude.com/keys/workload-identity',
            console_label: 'Open Console',
            probe_ok: true,
            issuer_reachability: 'public',
            claims: { iss: 'https://accounts.google.com' },
            default_audience: 'https://api.anthropic.com',
            requires_custom_audience: false,
            warnings: [],
            registration_steps: [],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/admin/v1/upstreams') && init?.method === 'POST') {
        attempts.push(body);
        if (responseMode === 'conflict') {
          return new Response(
            JSON.stringify({
              error: 'upstream_name_conflict',
              detail: 'An upstream named "Anthropic WIF" already exists.',
            }),
            { status: 409, headers: { 'Content-Type': 'application/json' } },
          );
        }
        if (responseMode === 'stage_fail') {
          return new Response(
            JSON.stringify({
              error: 'wif_preflight_failed',
              detail: 'Audience mismatch at Stage 2',
              stages: {
                stage1: { status: 'passed', detail: 'Stage 1 ok' },
                stage2: { status: 'failed', detail: 'Audience mismatch' },
                stage3: { status: 'skipped', detail: 'Skipped' },
              },
            }),
            { status: 400, headers: { 'Content-Type': 'application/json' } },
          );
        }
        if (responseMode === 'unverified' && !body.allow_unverified) {
          return new Response(
            JSON.stringify({
              error: 'wif_stage3_unverified',
              detail: 'Stage 3 probe returned 404.',
              stages: {
                stage1: { status: 'passed', detail: 'Stage 1 ok' },
                stage2: { status: 'passed', detail: 'Stage 2 ok' },
                stage3: { status: 'unverified', detail: '404 model not found' },
              },
            }),
            { status: 422, headers: { 'Content-Type': 'application/json' } },
          );
        }
        return new Response(
          JSON.stringify(
            upstream({
              id: 'u-vos-1',
              name: String(body.name ?? 'Anthropic WIF'),
              kind: 'anthropic_api_key',
              credential_mode: 'wif',
              wif_config: body.wif_config as Upstream['wif_config'],
            }),
          ),
          { status: 201, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({}), { status: 404 });
    }),
  );

  const onCreated = vi.fn();
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  render(
    <QueryClientProvider client={qc}>
      <UpstreamConnectDialog
        target={{
          mode: 'create',
          initialWifIdentityId: 'gke-main',
          initialProvider: 'anthropic',
        }}
        onClose={() => {}}
        onCreated={onCreated}
      />
    </QueryClientProvider>,
  );

  const dialog = await screen.findByRole('dialog');
  await within(dialog).findByTestId('wif-handoff-input');
  await pasteInto(
    within(dialog).getByTestId('wif-handoff-input'),
    JSON.stringify({
      schema: 'cc-lb.wif.handoff.v1',
      provider: 'anthropic',
      exchange_kind: 'anthropic_rfc7523',
      identity_id: 'gke-main',
      federation_rule_id: 'fdrl_vos_01',
      organization_id: 'd816d349-7981-4b71-b6be-f28de13682ea',
      service_account_id: 'svac_vos_01',
    }),
  );
  await within(dialog).findByTestId('wif-parsed-bar');

  // 1) 409 name conflict focuses Name input and shows inline error
  const submitBtn = within(dialog).getByTestId('wif-connect-submit');
  await user.click(submitBtn);
  const conflictMsg = await within(dialog).findByText(/already exists/);
  expect(conflictMsg).toBeTruthy();
  const nameInput = within(dialog).getByTestId('wif-name-input');
  expect(document.activeElement).toBe(nameInput);
  expect(nameInput.getAttribute('aria-invalid')).toBe('true');

  // 2) 400 stage failure renders WifPreflightStages in statusSlot
  responseMode = 'stage_fail';
  await fillField(nameInput, 'Unique WIF');
  await user.click(submitBtn);
  const stagesEl = await within(dialog).findByTestId('wif-preflight-stages');
  expect(stagesEl.textContent).toContain('Audience mismatch');

  // 3) 422 unverified keeps primary as Re-verify & save, puts Save unverified inside warning notice
  responseMode = 'unverified';
  await user.click(submitBtn);
  await vi.waitFor(() => {
    expect(submitBtn.textContent).toContain('Re-verify & save');
    expect(within(dialog).getByTestId('wif-save-unverified')).toBeTruthy();
  });

  // Editing any field clears unverified warning back to Add WIF
  await fillField(nameInput, 'Unique WIF 2');
  await vi.waitFor(() => {
    expect(submitBtn.textContent).toBe('Add WIF');
    expect(within(dialog).queryByTestId('wif-save-unverified')).toBeNull();
  });

  // Re-submit hits 422 again -> click explicit Save unverified button -> sends allow_unverified: true
  await user.click(submitBtn);
  const saveUnverifiedBtn = await within(dialog).findByTestId(
    'wif-save-unverified',
  );
  await user.click(saveUnverifiedBtn);
  await vi.waitFor(() => {
    expect(onCreated).toHaveBeenCalledTimes(1);
  });
  expect(attempts.at(-1)?.allow_unverified).toBe(true);
  cleanup();
});

test('Edit WIF hides single-step wizard rail, shows bound identity summary, and Switch WIF -> API key shows warning notice', async () => {
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/admin/v1/upstreams/catalog')) {
        return new Response(
          JSON.stringify({
            wif_runtime: {
              enabled: true,
              file_roots_configured: false,
              k8s_token_request_enabled: false,
              cloud_metadata_enabled: true,
              spiffe_socket_enabled: false,
              preflight_supported: true,
              identities: [
                {
                  id: 'gke-main',
                  label: 'GKE Metadata',
                  kind: 'gcp_metadata',
                  target_summary: 'metadata default SA',
                  allowed_providers: ['anthropic'],
                  compatible_providers: ['anthropic'],
                  supports_google_direct: false,
                  available: true,
                },
              ],
            },
            kinds: [],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({}), { status: 404 });
    }),
  );

  const wifUpstream = upstream({
    id: 'u-wif-edit-1',
    name: 'Anthropic WIF',
    kind: 'anthropic_api_key',
    credential_mode: 'wif',
    wif_config: {
      version: 1,
      identity_id: 'gke-main',
      exchange: {
        kind: 'anthropic_rfc7523',
        federation_rule_id: 'fdrl_01',
        organization_id: 'd816d349-7981-4b71-b6be-f28de13682ea',
        service_account_id: 'svac_01',
      },
    },
  });
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  const { rerender } = render(
    <QueryClientProvider client={qc}>
      <UpstreamConnectDialog
        target={{ mode: 'wif-replace', upstream: wifUpstream }}
        onClose={() => {}}
        onCreated={() => {}}
      />
    </QueryClientProvider>,
  );

  const editDialog = await screen.findByRole('dialog');
  expect(editDialog.querySelector('[data-slot="wizard-rail"]')).toBeNull();
  expect(within(editDialog).getByText(/gke-main/)).toBeTruthy();

  rerender(
    <QueryClientProvider client={qc}>
      <UpstreamConnectDialog
        target={{ mode: 'replace', upstream: wifUpstream }}
        onClose={() => {}}
        onCreated={() => {}}
      />
    </QueryClientProvider>,
  );

  const revertDialog = await screen.findByRole('dialog');
  expect(
    within(revertDialog).getByText(/Switch Anthropic WIF to API key/),
  ).toBeTruthy();
  expect(
    within(revertDialog).getByText(
      /Saving removes the WIF configuration and stores the API key\./,
    ),
  ).toBeTruthy();
  cleanup();
});
