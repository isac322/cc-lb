// @vitest-environment jsdom
import { readFileSync } from 'node:fs';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  RouterProvider,
} from '@tanstack/react-router';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AUTH_REQUIRED_EVENT, type AuthSession } from '../lib/api';
import { getAdminToken, setAdminToken } from '../lib/auth';
import { AuthSessionProvider } from '../lib/authSession';
import { UpstreamStatesProvider } from '../lib/hooks/useUpstreamStates';
import { sessionWith } from '../lib/test-utils/sessionPolicy';
import {
  Answer,
  fakeServer,
  upstreamOf,
} from '../lib/test-utils/upstreamsPage';
import { CommandPalette } from './CommandPalette';

const SCHEMA = JSON.parse(
  readFileSync(`${import.meta.dirname}/../../../config-schema.json`, 'utf-8'),
) as { properties: Record<string, { default?: unknown }> };
const DEFAULTS = Object.fromEntries(
  Object.entries(SCHEMA.properties).map(([key, schema]) => [
    key,
    schema.default,
  ]),
);

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  fakeServer({
    replies: {
      'config/editor': {
        schema: SCHEMA,
        default_config: DEFAULTS,
        file_config: {},
        effective_config: DEFAULTS,
        draft: null,
        revision: 1,
        saved_at_unix_secs: null,
        last_validated_revision: null,
        last_validation: null,
        file: { path: '/cc-lb.toml', exists: true, mode: 'writable' },
        overrides: [],
      },
      principals: {
        principals: [
          { id: 'p-ada', name: 'ada', kind: 'human', enabled: true },
          { id: 'p-old', name: 'old', kind: 'machine', enabled: false },
        ].map((principal) => ({
          revision: 1,
          allowed_models: [],
          allowed_upstreams: [],
          default_limits: [],
          ...principal,
        })),
      },
      'upstreams/limit-resets': { upstreams: [] },
    },
  });
});

afterEach(() => {
  localStorage.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function openPalette(
  initialQuery = '',
  {
    session = { ...sessionWith([]), mode: 'off' as const },
    onOpenChange = () => {},
  }: { session?: AuthSession; onOpenChange?: (open: boolean) => void } = {},
) {
  const root = createRootRoute({
    component: () => (
      <UpstreamStatesProvider>
        <CommandPalette
          open
          initialQuery={initialQuery}
          onOpenChange={onOpenChange}
        />
      </UpstreamStatesProvider>
    ),
  });
  const router = createRouter({
    routeTree: root.addChildren(
      ['/', '/settings', '/principals'].map((path) =>
        createRoute({ getParentRoute: () => root, path }),
      ),
    ),
    history: createMemoryHistory({ initialEntries: ['/'] }),
  });
  await router.load();
  render(
    <QueryClientProvider
      client={
        new QueryClient({ defaultOptions: { queries: { retry: false } } })
      }
    >
      <AuthSessionProvider session={session} refreshSession={vi.fn()}>
        <RouterProvider router={router as never} />
      </AuthSessionProvider>
    </QueryClientProvider>,
  );
  return router;
}

describe('choosing a principal for an action', () => {
  it.each([
    ['Issue key for ', { view: 'keys', dialog: 'issue-key' }, ''],
    ['Edit routing of ', { view: 'routing' }, 'principal-router'],
  ])(
    '%s offers only principals, and Enter takes one',
    async (text, search, hash) => {
      const user = userEvent.setup();
      const router = await openPalette(text);
      await screen.findByRole('option', { name: /ada/ });
      await waitFor(() => expect(screen.queryByText(/^Loading/)).toBeNull());
      const options = screen.getAllByRole('option');
      expect(options.map((option) => option.textContent)).toEqual([
        `${text}ada`,
        `${text}oldOff`,
      ]);
      await user.click(screen.getByRole('combobox'));
      await user.keyboard('{Enter}');
      await waitFor(() =>
        expect(router.state.location).toMatchObject({
          pathname: '/principals',
          search: { selectedId: 'p-ada', ...search },
          hash,
        }),
      );
    },
  );
});

describe('upstreams in the command palette', () => {
  const seed = () =>
    fakeServer({
      upstreams: [
        upstreamOf('anthropic_oauth', 'team-a', {
          account_email: 'Ada.Lovelace@example.test',
        }),
        upstreamOf('openai_oauth', 'team-b', {
          account_email: 'grace@example.test',
        }),
      ],
    });

  it.each(['ada.lovelace@example.test', 'lovelace'])(
    'finds one by its account email: %s',
    async (query) => {
      seed();
      await openPalette(query);
      await screen.findByRole('option', { name: /team-a/ });
      expect(screen.queryByRole('option', { name: /team-b/ })).toBeNull();
    },
  );

  it('does not match an email the role may not read', async () => {
    seed();
    await openPalette('team-a', {
      session: sessionWith(['upstreams:read']),
    });
    await screen.findByRole('option', { name: /team-a/ });
    const input = screen.getByRole('combobox');
    await userEvent.clear(input);
    await userEvent.type(input, 'lovelace');
    await waitFor(() =>
      expect(screen.queryByRole('option', { name: /team-a/ })).toBeNull(),
    );
  });
});

describe('settings in the command palette', () => {
  it.each([
    ['proxy_keys.disabled', 'Setting, Client sign-in'],
    ['jitter', 'Setting, Background jobs'],
    ['OpenAI sign-in URL', 'Setting, Provider sign-in'],
  ])(
    'finds %s under the name Settings gives its group',
    async (query, group) => {
      const user = userEvent.setup();
      await openPalette();
      await user.type(await screen.findByRole('combobox'), query);
      const options = await screen.findAllByRole(
        'option',
        {},
        { timeout: 5000 },
      );
      expect(options[0]?.textContent).toContain(group);
    },
  );

  it('opens the field it found', async () => {
    const user = userEvent.setup();
    const router = await openPalette();
    await user.type(await screen.findByRole('combobox'), 'OpenAI sign-in URL');
    await user.click(
      await screen.findByRole('option', { name: /OpenAI sign-in URL/ }),
    );
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        category: 'identity',
        field: 'oauth.openai.authorize_url',
      }),
    );
  });

  it.each([
    ['timezone', /Time zone/, 'display'],
    ['backup', /Export configuration/, 'history'],
  ])(
    'finds %s, which is not in the config file',
    async (query, name, place) => {
      const user = userEvent.setup();
      const router = await openPalette();
      await user.type(await screen.findByRole('combobox'), query);
      await user.click(await screen.findByRole('option', { name }));
      await waitFor(() =>
        expect(router.state.location.search).toMatchObject({ category: place }),
      );
    },
  );
});

describe('what the search can and cannot find', () => {
  it('says that a list failed instead of finding nothing', async () => {
    fakeServer({
      replies: { principals: new Answer(500, { error: 'internal' }) },
    });
    await openPalette('ada.park');
    expect(await screen.findByText('Could not load principals')).toBeDefined();
    expect(screen.queryByText('No matches found.')).toBeNull();
  });

  it('puts the object with the pasted ID before the lookups in Logs', async () => {
    const id = 'aa028165-d8b4-43e3-9a6b-5682f62d7903';
    fakeServer({
      replies: {
        principals: {
          principals: [
            {
              id,
              name: 'ada',
              kind: 'human',
              enabled: true,
              revision: 1,
              allowed_models: [],
              allowed_upstreams: [],
              default_limits: [],
            },
          ],
        },
      },
    });
    const router = await openPalette(id);
    await screen.findByRole('option', { name: /^ada/ });
    await userEvent.setup().keyboard('{Enter}');
    await waitFor(() =>
      expect(router.state.location.search).toEqual({ selectedId: id }),
    );
  });

  it('looks a pasted session up across all time', async () => {
    fakeServer();
    const id = 'aa028165-d8b4-43e3-9a6b-5682f62d7903';
    const router = await openPalette(id);
    await userEvent
      .setup()
      .click(await screen.findByRole('option', { name: /^Show session/ }));
    await waitFor(() =>
      expect(router.state.location.search).toEqual({
        session_id: id,
        since_unix_secs: 0,
      }),
    );
  });

  it('offers no lookup in Logs to a role that cannot read them', async () => {
    await openPalette('req_01abcDEF23', {
      session: sessionWith(['principals:read']),
    });
    expect(await screen.findByText('No matches found.')).toBeDefined();
  });

  it.each([
    ['view as', /View as a role/],
    ['help', /Documentation/],
  ])('finds something for %s', async (query, name) => {
    await openPalette(query);
    expect(await screen.findByRole('option', { name })).toBeDefined();
  });

  it('signs out of the shared token, and offers it to nobody else', async () => {
    const required = vi.fn();
    window.addEventListener(AUTH_REQUIRED_EVENT, required, { once: true });
    setAdminToken('secret');
    await openPalette('logout', {
      session: { ...sessionWith([]), mode: 'off', kind: 'break_glass' },
    });
    await userEvent
      .setup()
      .click(await screen.findByRole('option', { name: 'Sign out' }));
    expect(getAdminToken()).toBeNull();
    expect(required).toHaveBeenCalledOnce();
  });

  it('is closed by Back, on the page it was opened over', async () => {
    const onOpenChange = vi.fn();
    const router = await openPalette('', { onOpenChange });
    await waitFor(() => expect(router.history.length).toBe(2));
    router.history.back();
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(router.state.location.pathname).toBe('/');
  });
});

describe('the shortcut', () => {
  const press = (init: KeyboardEventInit) =>
    window.dispatchEvent(
      new KeyboardEvent('keydown', { ctrlKey: true, ...init }),
    );

  it('answers to its own keys only, on any keyboard layout', async () => {
    const onOpenChange = vi.fn();
    await openPalette('', { onOpenChange });
    press({ key: 'K', code: 'KeyK', shiftKey: true });
    press({ key: 'k', code: 'KeyK', altKey: true });
    press({ key: 'k', code: 'KeyK', metaKey: true });
    expect(onOpenChange).not.toHaveBeenCalled();
    press({ key: 'k', code: 'KeyK' });
    press({ key: 'ㅏ', code: 'KeyK' });
    expect(onOpenChange).toHaveBeenCalledTimes(2);
  });
});
