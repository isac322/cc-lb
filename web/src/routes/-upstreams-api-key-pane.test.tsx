// Settings and billing of API-key and Vertex upstreams, on the real page over
// a fake server. The Connection rows have their own component tests.
import {
  cleanup,
  fireEvent,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { undoToast } from '../components/kit/undoToast';
import type { Upstream } from '../lib/api';
import {
  Answer,
  fakeServer,
  HOUR,
  keyUsage,
  nowSecs,
  renderUpstreams,
  upstreamOf,
} from '../lib/test-utils/upstreamsPage';

vi.mock('../components/kit/undoToast', () => ({ undoToast: vi.fn() }));

type Access = NonNullable<Upstream['api_key_access']>;

const ACCEPTED: Access = {
  verified: true,
  checked_at_unix_secs: nowSecs() - HOUR,
  key_class: 'org_scoped',
  key_type: 'service_account',
  inference: 'ok',
  workspace: { mode: 'selected', id: 'wrkspc_01Main', name: 'Main' },
  workspace_list: 'ok',
  usage_report: 'ok',
  last_error: null,
};
const REJECTED: Access = {
  ...ACCEPTED,
  inference: 'denied',
  usage_report: 'not_applicable',
  last_error: 'key_invalid',
};

beforeEach(() => {
  window.localStorage.clear();
  window.sessionStorage.clear();
  window.scrollTo = vi.fn();
  Element.prototype.scrollIntoView = vi.fn();
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const connectionSection = () =>
  waitFor(() => {
    const section = document.getElementById('upstream-connection');
    if (!section) throw new Error('No Connection section');
    return section;
  });

async function openPane(
  kind: Upstream['kind'],
  overrides: Partial<Upstream> = {},
  replies: Record<string, unknown> = {},
) {
  const server = fakeServer({
    upstreams: [upstreamOf(kind, 'k', overrides)],
    replies,
  });
  await renderUpstreams('?selectedId=id-k&view=setup');
  return { server, connection: await connectionSection() };
}

const openTab = async (name: 'Usage' | 'Connection') =>
  fireEvent.click(await screen.findByRole('tab', { name }));
const usageCard = async () => {
  await openTab('Usage');
  return screen.findByTestId('api-usage-card');
};

describe('key check', () => {
  test.each([
    ['anthropic_api_key', null, 'Accepted by Anthropic'],
    [
      'anthropic_api_key',
      'https://proxy.example.com',
      'Accepted by your endpoint',
    ],
    ['openai_api_key', null, 'Accepted by OpenAI'],
    ['gemini_api_key', null, 'Accepted by Google'],
    ['xai_api_key', null, 'Accepted by xAI'],
    ['muse_api_key', null, 'Accepted by Meta'],
  ] as const)('%s at %s: %s', async (kind, base_url, words) => {
    const { connection } = await openPane(kind, {
      base_url,
      api_key_access: ACCEPTED,
    });
    expect(within(connection).getByText(words)).toBeDefined();
  });

  test.each([
    ['anthropic_api_key', 'https://proxy.example.com'],
    ['openai_api_key', null],
    ['gemini_api_key', null],
  ] as const)(
    'a rejected %s at %s never blames Anthropic',
    async (kind, base_url) => {
      const { connection } = await openPane(kind, {
        base_url,
        api_key_access: { ...REJECTED, provider: 'anthropic' },
      });
      expect(connection.textContent).toContain('Key rejected');
      expect(connection.textContent).not.toContain('Anthropic');
    },
  );

  test('a rejected key is fixed from Connection', async () => {
    const { connection } = await openPane('anthropic_api_key', {
      api_key_access: REJECTED,
    });
    expect(
      within(connection).getByText(
        'Check for a typo or an expired or deleted key.',
      ),
    ).toBeDefined();
    fireEvent.click(
      within(connection).getByRole('button', { name: 'Replace key' }),
    );
    expect(
      await screen.findByRole('dialog', { name: 'Replace key for k' }),
    ).toBeDefined();
  });

  test('a failed re-check says why, in place', async () => {
    const { server, connection } = await openPane(
      'anthropic_api_key',
      { api_key_access: { ...ACCEPTED, verified: false } },
      {
        'POST upstreams/id-k/preflight': new Answer(504, {
          error: 'probe_unreachable',
          message: 'timed out',
        }),
      },
    );
    fireEvent.click(
      within(connection).getByRole('button', { name: 'Re-check' }),
    );
    const alert = await within(connection).findByRole('alert');
    expect(alert.textContent).toContain('timed out');
    expect(
      server.requests.filter(({ method }) => method === 'POST'),
    ).toHaveLength(1);
  });

  test('an endpoint draft survives opening the workspace editor', async () => {
    const { connection } = await openPane(
      'anthropic_api_key',
      { api_key_access: ACCEPTED },
      { 'upstreams/id-k/workspaces': { items: [] } },
    );
    fireEvent.click(
      within(connection).getByRole('button', { name: 'Change endpoint' }),
    );
    fireEvent.change(within(connection).getByLabelText('Base URL'), {
      target: { value: 'https://proxy.example.com' },
    });
    fireEvent.click(
      within(connection).getByRole('button', { name: 'Edit workspace' }),
    );
    expect(
      within(connection).getByLabelText<HTMLInputElement>('Base URL').value,
    ).toBe('https://proxy.example.com');
  });
});

describe('usage reports', () => {
  test('stopped reports name the fix once, beside the figures', async () => {
    await openPane(
      'anthropic_api_key',
      {},
      {
        'upstreams/id-k/usage': keyUsage({
          stale: true,
          fix: { code: 'usage_poll_failed' },
        }),
      },
    );
    const card = await usageCard();
    expect(await within(card).findByText('Last report')).toBeDefined();
    expect(card.textContent).toContain('Usage reports stopped.');
    expect(card.textContent).toContain('role to Admin');
    await openTab('Connection');
    await connectionSection();
    expect(screen.queryByTestId('api-key-usage-mode')).toBeNull();
    expect(document.body.textContent).not.toContain('role to Admin');
  });

  test('an outage at the provider asks for no key or role change', async () => {
    await openPane(
      'anthropic_api_key',
      {},
      { 'upstreams/id-k/usage': keyUsage({ stale: true }) },
    );
    const card = await usageCard();
    expect(await within(card).findByText('Last report')).toBeDefined();
    expect(document.body.textContent).not.toContain('role to Admin');
    expect(document.body.textContent).not.toContain('Usage reports stopped');
    await openTab('Connection');
    await connectionSection();
    expect(document.body.textContent).not.toContain('role to Admin');
    expect(document.body.textContent).not.toContain('Usage reports stopped');
  });

  test('before the first report the card says when it comes', async () => {
    await openPane(
      'anthropic_api_key',
      {},
      { 'upstreams/id-k/usage': keyUsage({ source: 'estimated' }) },
    );
    expect(
      await within(await usageCard()).findByText(
        /reported figures arrive within 5 min/i,
      ),
    ).toBeDefined();
  });

  test.each([
    ['anthropic_api_key', 'https://platform.claude.com/settings/billing'],
    ['muse_api_key', 'https://dev.meta.ai/billing'],
    ['xai_api_key', null],
  ] as const)('%s: a failed load shows no figure', async (kind, billing) => {
    await openPane(kind, {}, { 'upstreams/id-k/usage': new Answer(500) });
    const card = within(await usageCard());
    expect(await card.findByText('Could not load this month')).toBeDefined();
    expect(card.queryByText(/\$\d/)).toBeNull();
    // cc-lb knows no billing page for xAI; it must not send people to Claude.
    expect(
      card.queryByRole('link', { name: 'Billing' })?.getAttribute('href') ??
        null,
    ).toBe(billing);
  });

  test('a Muse billing stop leads to Meta billing', async () => {
    const usage = keyUsage();
    await openPane(
      'muse_api_key',
      {},
      {
        'upstreams/id-k/usage': {
          ...usage,
          month: {
            ...usage.month,
            billing_stop: {
              kind: 'muse_billing_error',
              observed_at_unix_secs: nowSecs() - HOUR,
            },
          },
        },
      },
    );
    const card = within(await usageCard());
    expect(
      await card.findByText(
        'Billing issue. Fix billing in the Meta Model API dashboard to resume requests.',
      ),
    ).toBeDefined();
    expect(
      card.getByRole('link', { name: 'Meta billing' }).getAttribute('href'),
    ).toBe('https://dev.meta.ai/billing');
  });
});

describe('Vertex AI', () => {
  const vertex = (
    overrides: Partial<Upstream> = {},
    target: Partial<NonNullable<Upstream['vertex']>> = {},
  ): Partial<Upstream> => ({
    api_key_access: ACCEPTED,
    vertex: {
      project_id: 'runbear',
      location: 'global',
      api_version: 'v1beta1',
      express: false,
      credential_type: 'service_account',
      quota_project_id: null,
      ...target,
    },
    ...overrides,
  });
  const failing = (last_apply_error: string): Upstream['status'] => ({
    last_apply_error,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  });

  test('an Express key says that it has no project and what it can do', async () => {
    const { connection } = await openPane(
      'vertex_api_key',
      vertex({}, { express: true, project_id: null, credential_type: null }),
    );
    expect(within(connection).getByText('Project')).toBeDefined();
    expect(within(connection).getByText('None')).toBeDefined();
    expect(within(connection).queryByText('Location')).toBeNull();
    expect(
      within(connection).getByText('Generate, stream and count tokens'),
    ).toBeDefined();
  });

  test.each([
    ['vertex_api_key', {}, null, 'us, eu'],
    ['vertex_api_key', { fallback_locations: ['eu', 'us'] }, null, 'eu, us'],
    ['vertex_credential', { location: 'us-central1' }, null, 'None'],
    ['vertex_credential', {}, 'https://vertex.example.test', null],
    ['vertex_api_key', { express: true, project_id: null }, null, null],
  ] as const)(
    '%s with %o at %s falls back to %s',
    async (kind, target, base_url, words) => {
      const { connection } = await openPane(
        kind,
        vertex(
          { base_url },
          target as Partial<NonNullable<Upstream['vertex']>>,
        ),
      );
      if (words === null) {
        expect(within(connection).queryByText('Fallback locations')).toBeNull();
        return;
      }
      expect(within(connection).getByText(words)).toBeDefined();
      fireEvent.click(
        within(connection).getByRole('button', {
          name: 'Edit fallback locations',
        }),
      );
      // In place, with the cursor in the field whose Edit was pressed.
      const field = await within(connection).findByRole('textbox', {
        name: /^Fallback locations/,
      });
      expect(document.activeElement).toBe(field);
      expect(screen.queryByRole('dialog')).toBeNull();
    },
  );

  test.each([
    [
      'Edit project and location',
      /^Location/,
      ' us-central1 ',
      { location: 'us-central1' },
      { location: 'global' },
      'Project and location for k changed',
    ],
    [
      'Edit fallback locations',
      /^Fallback locations/,
      'eu us',
      { fallback_locations: ['eu', 'us'] },
      { fallback_locations: [] },
      'Fallback locations for k changed',
    ],
  ])(
    '%s saves only what changed, and Undo puts it back',
    async (edit, label, typed, body, previous, message) => {
      const { server, connection } = await openPane('vertex_api_key', vertex());
      const bodies: unknown[] = [];
      const write = globalThis.fetch;
      vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
        if (init?.method === 'PUT') bodies.push(JSON.parse(String(init.body)));
        return write(input, init);
      });
      server.replies['PUT upstreams/id-k'] = () => {
        const [current] = server.upstreams as [Upstream];
        const { vertex: target } = current;
        const saved = {
          ...current,
          spec_revision: current.spec_revision + 1,
          vertex: { ...target, ...(bodies.at(-1) as object) },
        } as Upstream;
        server.upstreams = [saved];
        return saved;
      };
      fireEvent.click(within(connection).getByRole('button', { name: edit }));
      const field = await within(connection).findByRole('textbox', {
        name: label,
      });
      fireEvent.change(field, { target: { value: typed } });
      // Two at once are one save.
      fireEvent.submit(field);
      fireEvent.submit(field);
      await waitFor(() =>
        expect(undoToast).toHaveBeenCalledWith(
          expect.objectContaining({ message }),
        ),
      );
      expect(bodies).toEqual([body]);
      expect(screen.queryByRole('textbox', { name: label })).toBeNull();
      vi.mocked(undoToast).mock.lastCall?.[0].onUndo();
      await waitFor(() => expect(bodies).toEqual([body, previous]));
    },
  );

  test('a refused credential is not serving and can be replaced', async () => {
    const { connection } = await openPane(
      'vertex_credential',
      vertex({
        api_key_access: REJECTED,
        status: failing('vertex_credential_invalid_grant'),
      }),
    );
    expect(within(connection).getByText('Credential rejected')).toBeDefined();
    expect(
      screen.getByRole('button', { name: 'Credential rejected, not serving' }),
    ).toBeDefined();
    fireEvent.click(
      within(connection).getByRole('button', { name: 'Replace credential' }),
    );
    expect(await screen.findByRole('dialog')).toBeDefined();
  });

  test('a passing Google failure is not called a rejection', async () => {
    const { connection } = await openPane(
      'vertex_credential',
      vertex({ status: failing('vertex_credential_transient') }),
    );
    expect(connection.textContent).not.toContain('Credential rejected');
    expect(
      within(connection).getByText('vertex_credential_transient'),
    ).toBeDefined();
    expect(screen.queryByRole('button', { name: /not serving/ })).toBeNull();
  });

  test('without a credential it asks for one', async () => {
    const { connection } = await openPane(
      'vertex_credential',
      vertex({
        api_key_access: null,
        status: failing(
          'vertex credential upstream missing credential ciphertext',
        ),
      }),
    );
    expect(within(connection).getByText('No credential')).toBeDefined();
    expect(
      within(connection).getByRole('button', { name: 'Add credential' }),
    ).toBeDefined();
  });

  test('billing opens the credits of its own project', async () => {
    await openPane('vertex_credential', vertex());
    const link = await within(await usageCard()).findByRole('link', {
      name: 'Billing',
    });
    expect(link.getAttribute('href')).toBe(
      'https://console.cloud.google.com/billing/credits?project=runbear',
    );
  });
});

describe('switching to workload identity', () => {
  const NAME = 'Switch to workload identity';
  const catalog = (enabled: boolean, providers?: string[]) => ({
    'upstreams/catalog': {
      providers: [],
      wif_runtime: {
        enabled,
        identities: providers
          ? [
              {
                id: 'cluster',
                label: 'Cluster',
                available: true,
                compatible_providers: providers,
              },
            ]
          : [],
      },
    },
  });

  test('a switch the server cannot take stays, with its reason', async () => {
    for (const kind of [
      'anthropic_api_key',
      'openai_api_key',
      'gemini_api_key',
      'vertex_credential',
    ] as const) {
      for (const [replies, reason] of [
        [catalog(false), /turned off in the server configuration/],
        [catalog(true, ['other']), /No workload identity fits this provider/],
      ] as const) {
        const { connection } = await openPane(
          kind,
          { api_key_access: ACCEPTED },
          replies,
        );
        const button = await waitFor(() => {
          const found = within(connection).getByRole('button', {
            name: NAME,
          });
          expect(found.getAttribute('aria-disabled')).toBe('true');
          return found;
        });
        expect(connection.textContent).not.toMatch(reason);
        fireEvent.click(button);
        expect(await screen.findByText(reason)).toBeDefined();
        expect(
          screen.queryByRole('dialog', { name: /workload identity/i }),
        ).toBeNull();
        cleanup();
      }
    }
  });

  test('a switch the server can take opens the dialog', async () => {
    const { connection } = await openPane(
      'anthropic_api_key',
      { api_key_access: ACCEPTED },
      catalog(true, ['anthropic']),
    );
    const button = within(connection).getByRole('button', { name: NAME });
    expect(button.getAttribute('aria-disabled')).toBeNull();
    fireEvent.click(button);
    expect(await screen.findByRole('dialog')).toBeDefined();
  });

  test.each(['vertex_api_key', 'xai_api_key'] as const)(
    '%s has no such switch',
    async (kind) => {
      const { connection } = await openPane(
        kind,
        { api_key_access: ACCEPTED },
        catalog(true, []),
      );
      expect(
        within(connection).queryByRole('button', { name: NAME }),
      ).toBeNull();
    },
  );
});

test('a subscription keeps its endpoint editable when its sign-in status fails', async () => {
  const { connection } = await openPane(
    'anthropic_oauth',
    { base_url: 'https://proxy.example.com' },
    { 'upstreams/id-k/oauth/status': new Answer(500) },
  );
  const row = await within(connection).findByTestId('upstream-endpoint-row');
  expect(row.textContent).toContain('https://proxy.example.com');
  expect(
    within(row).getByRole('button', { name: 'Change endpoint' }),
  ).toBeDefined();
  expect(screen.queryByTestId('api-usage-card')).toBeNull();
});
