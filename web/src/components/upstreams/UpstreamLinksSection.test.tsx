import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import type { Upstream } from '../../lib/api';
import { UpstreamLinksSection } from './UpstreamLinksSection';

function makeUpstream(overrides: Partial<Upstream> = {}): Upstream {
  return {
    id: 'u-sub-1',
    name: 'Claude Max Sub',
    kind: 'anthropic_oauth',
    credential_mode: 'oauth',
    enabled: true,
    base_url: null,
    warmup_enabled: false,
    warmup_dialect_plugin: null,
    spec_revision: 1,
    status: {
      last_apply_error: null,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
    links: [],
    ...overrides,
  };
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

test('subscription upstream links existing API credit upstream inline, jumps, unlinks, and launches WIF create-and-link', async () => {
  const calls: Array<{ method: string; url: string; body?: unknown }> = [];
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? 'GET';
      const body =
        typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
      calls.push({ method, url, body });
      if (
        method === 'POST' &&
        url.endsWith('/admin/v1/upstreams/u-sub-1/links')
      ) {
        return new Response(
          JSON.stringify({
            peer_id: 'u-wif-1',
            peer_name: 'Anthropic WIF Credits',
            peer_kind: 'anthropic_api_key',
            peer_credential_mode: 'wif',
            peer_enabled: true,
            direction: 'outgoing',
            relation: 'subscription_credits',
            created_at_unix_secs: 1700000000,
          }),
          { status: 201, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (
        method === 'DELETE' &&
        url.includes('/admin/v1/upstreams/u-sub-1/links/u-wif-1')
      ) {
        return new Response(null, { status: 204 });
      }
      return new Response(JSON.stringify({}), { status: 404 });
    }),
  );

  const sub = makeUpstream();
  const wifPeer = makeUpstream({
    id: 'u-wif-1',
    name: 'Anthropic WIF Credits',
    kind: 'anthropic_api_key',
    credential_mode: 'wif',
  });
  const onSelectUpstream = vi.fn();
  const onCreateAndLinkWif = vi.fn();
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });

  const { rerender } = render(
    <QueryClientProvider client={qc}>
      <UpstreamLinksSection
        upstream={sub}
        allUpstreams={[sub, wifPeer]}
        canUpdate
        canCreate
        onSelectUpstream={onSelectUpstream}
        onCreateAndLinkWif={onCreateAndLinkWif}
      />
    </QueryClientProvider>,
  );

  expect(screen.getByText('Linked API credits')).toBeTruthy();
  expect(screen.getByText('No API credit upstreams linked yet.')).toBeTruthy();

  fireEvent.click(screen.getByTestId('link-api-credits-btn'));
  const panel = await screen.findByTestId('link-api-credits-panel');
  fireEvent.click(within(panel).getByTestId('confirm-link-upstream-btn'));

  await vi.waitFor(() => {
    expect(
      calls.some(
        (c) =>
          c.method === 'POST' &&
          c.url.endsWith('/admin/v1/upstreams/u-sub-1/links'),
      ),
    ).toBe(true);
  });

  // Launch WIF create-and-link callback
  fireEvent.click(screen.getByTestId('link-api-credits-btn'));
  fireEvent.click(screen.getByTestId('create-and-link-wif-btn'));
  expect(onCreateAndLinkWif).toHaveBeenCalledWith(sub);

  // Re-render with hydrated link -> jump and unlink
  const linkedSub = makeUpstream({
    links: [
      {
        peer_id: 'u-wif-1',
        peer_name: 'Anthropic WIF Credits',
        peer_kind: 'anthropic_api_key',
        peer_credential_mode: 'wif',
        peer_enabled: true,
        direction: 'outgoing',
        relation: 'subscription_credits',
        created_at_unix_secs: 1700000000,
      },
    ],
  });
  rerender(
    <QueryClientProvider client={qc}>
      <UpstreamLinksSection
        upstream={linkedSub}
        allUpstreams={[linkedSub, wifPeer]}
        canUpdate
        canCreate
        onSelectUpstream={onSelectUpstream}
        onCreateAndLinkWif={onCreateAndLinkWif}
      />
    </QueryClientProvider>,
  );

  fireEvent.click(screen.getByTestId('upstream-link-jump-u-wif-1'));
  expect(onSelectUpstream).toHaveBeenCalledWith('u-wif-1');

  fireEvent.click(screen.getByTestId('upstream-unlink-u-wif-1'));
  await vi.waitFor(() => {
    expect(
      calls.some(
        (c) =>
          c.method === 'DELETE' &&
          c.url.includes('/admin/v1/upstreams/u-sub-1/links/u-wif-1'),
      ),
    ).toBe(true);
  });
});

test('non-subscription upstream hides link section when unlinked and renders Linked subscription when linked', () => {
  const qc = new QueryClient();
  const api = makeUpstream({
    id: 'u-api-1',
    name: 'OpenAI Credits',
    kind: 'openai_api_key',
    credential_mode: 'wif',
    links: [],
  });
  const { container, rerender } = render(
    <QueryClientProvider client={qc}>
      <UpstreamLinksSection
        upstream={api}
        allUpstreams={[api]}
        canUpdate
        canCreate
        onSelectUpstream={() => {}}
        onCreateAndLinkWif={() => {}}
      />
    </QueryClientProvider>,
  );
  expect(container.textContent).toBe('');

  const onSelectUpstream = vi.fn();
  const linkedApi = makeUpstream({
    id: 'u-api-1',
    name: 'OpenAI Credits',
    kind: 'openai_api_key',
    credential_mode: 'wif',
    links: [
      {
        peer_id: 'u-sub-oa',
        peer_name: 'OpenAI Pro 200',
        peer_kind: 'openai_oauth',
        peer_credential_mode: 'oauth',
        peer_enabled: true,
        direction: 'incoming',
        relation: 'subscription_credits',
        created_at_unix_secs: 1700000000,
      },
    ],
  });
  rerender(
    <QueryClientProvider client={qc}>
      <UpstreamLinksSection
        upstream={linkedApi}
        allUpstreams={[linkedApi]}
        canUpdate
        canCreate
        onSelectUpstream={onSelectUpstream}
        onCreateAndLinkWif={() => {}}
      />
    </QueryClientProvider>,
  );
  expect(screen.getByText('Linked subscription')).toBeTruthy();
  fireEvent.click(screen.getByTestId('upstream-link-jump-u-sub-oa'));
  expect(onSelectUpstream).toHaveBeenCalledWith('u-sub-oa');
});
