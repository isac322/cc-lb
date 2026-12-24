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
import { AuthSessionProvider } from '../lib/authSession';
import { UpstreamStatesProvider } from '../lib/hooks/useUpstreamStates';
import { sessionWith } from '../lib/test-utils/sessionPolicy';
import { fakeServer } from '../lib/test-utils/upstreamsPage';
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
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function openPalette(initialQuery = '') {
  const root = createRootRoute({
    component: () => (
      <UpstreamStatesProvider>
        <CommandPalette
          open
          initialQuery={initialQuery}
          onOpenChange={() => {}}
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
      <AuthSessionProvider
        session={{ ...sessionWith([]), mode: 'off' }}
        refreshSession={vi.fn()}
      >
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
      const options = await screen.findAllByRole('option');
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
