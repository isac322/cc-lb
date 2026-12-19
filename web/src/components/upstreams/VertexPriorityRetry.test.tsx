import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import type { Upstream } from '../../lib/api';
import { AuthSessionProvider } from '../../lib/authSession';
import { useUpstreams } from '../../lib/queries';
import { VertexPriorityRetryRow } from './VertexPriorityRetry';

const UPSTREAMS = '/admin/v1/upstreams';
const fixture = {
  id: 'vertex-express',
  name: 'Vertex Express',
  kind: 'vertex_api_key',
  enabled: true,
  base_url: null,
  vertex: {
    express: true,
    project_id: null,
    location: null,
    credential_type: null,
    quota_project_id: null,
  },
  spec_revision: 7,
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
} satisfies Upstream;

function Subject() {
  const upstream = useUpstreams().data?.upstreams[0];
  return upstream ? <VertexPriorityRetryRow upstream={upstream} /> : null;
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

test.each([
  ['upstreams:update', false],
  ['upstream_credentials:update', true],
] as const)(
  'in enforce mode, %s leaves the Priority switch disabled: %s',
  (permission, disabled) => {
    render(
      <QueryClientProvider client={new QueryClient()}>
        <AuthSessionProvider
          session={{
            authority: 'issuer',
            subject: 'operator',
            kind: 'human',
            provider_id: 'access',
            auth_mode: 'external',
            mode: 'enforce',
            permissions: ['upstreams:read', permission],
            email: null,
            display_name: null,
            expires_at_unix_secs: null,
            catalog_epoch: 1,
            actor_id: null,
            actor_etag: null,
            settings_etag: 1,
          }}
          refreshSession={async () => {}}
        >
          <VertexPriorityRetryRow upstream={fixture} />
        </AuthSessionProvider>
      </QueryClientProvider>,
    );
    const control = screen.getByRole('switch', {
      name: 'Retry at Priority',
    }) as HTMLInputElement;
    expect(control.disabled).toBe(disabled);
  },
);

test('drops an unsaved Priority retry edit when the upstream changes', async () => {
  const client = new QueryClient();
  const row = (upstream: Upstream) => (
    <QueryClientProvider client={client}>
      <VertexPriorityRetryRow upstream={upstream} />
    </QueryClientProvider>
  );
  const user = userEvent.setup();
  const view = render(row(fixture));
  const toggle = () =>
    screen.getByRole('switch', {
      name: 'Retry at Priority',
    }) as HTMLInputElement;
  await user.click(toggle());
  expect(toggle().checked).toBe(true);
  expect(screen.getByRole('button', { name: 'Save changes' })).toBeDefined();

  view.rerender(row({ ...fixture, id: 'another-vertex' }));
  expect(toggle().checked).toBe(false);
  expect(screen.queryByRole('button', { name: 'Save changes' })).toBeNull();
  view.rerender(row(fixture));
  expect(toggle().checked).toBe(false);
});

test('saves or cancels a Priority retry edit without making a credential request', async () => {
  let upstream: Upstream = fixture;
  const writes: unknown[] = [];
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const path = String(input);
      if (path === UPSTREAMS && (!init?.method || init.method === 'GET')) {
        return Response.json({ upstreams: [upstream] });
      }
      const body = JSON.parse(String(init?.body));
      writes.push([
        init?.method,
        path,
        new Headers(init?.headers).get('if-match'),
        body,
      ]);
      if (path !== `${UPSTREAMS}/${fixture.id}` || init?.method !== 'PATCH') {
        return Response.json({ error: 'unexpected_request' }, { status: 400 });
      }
      upstream = {
        ...upstream,
        spec_revision: upstream.spec_revision + 1,
        vertex: { ...fixture.vertex, priority_retry: body.priority_retry },
      };
      return Response.json(upstream);
    }),
  );
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const user = userEvent.setup();
  render(
    <QueryClientProvider client={client}>
      <Subject />
    </QueryClientProvider>,
  );
  const input = (await screen.findByRole('switch', {
    name: 'Retry at Priority',
  })) as HTMLInputElement;
  expect(input.checked).toBe(false);
  input.focus();
  await user.keyboard(' ');
  expect(input.checked).toBe(true);
  expect(input.getAttribute('aria-describedby')).toBe(
    screen.getByText('Higher Priority rates apply to the retry.').id,
  );
  await user.click(screen.getByRole('button', { name: 'Cancel' }));
  expect(input.checked).toBe(false);
  expect(writes).toEqual([]);

  for (const checked of [true, false]) {
    await user.click(input);
    await user.click(screen.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => {
      expect(screen.queryByRole('button', { name: 'Save changes' })).toBeNull();
      expect(input.checked).toBe(checked);
    });
  }
  expect(writes).toEqual([
    ['PATCH', `${UPSTREAMS}/${fixture.id}`, 'W/"7"', { priority_retry: true }],
    ['PATCH', `${UPSTREAMS}/${fixture.id}`, 'W/"8"', { priority_retry: false }],
  ]);
});
