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
import { createSdkTestAgent } from '../../lib/test-utils/ui-sdk';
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
  const agent = createSdkTestAgent();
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
  const apiKeyPeer = makeUpstream({
    id: 'u-key-1',
    name: 'Anthropic API Credits',
    kind: 'anthropic_api_key',
    credential_mode: 'stored_secret',
  });
  const onSelectUpstream = vi.fn();
  const onCreateAndLinkWif = vi.fn();
  const onCreateAndLinkApiKey = vi.fn();
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });

  // Unlinked editable subscription renders a quiet 1-line section (CRD-1 A).
  const { rerender } = render(
    <QueryClientProvider client={qc}>
      <UpstreamLinksSection
        upstream={sub}
        allUpstreams={[sub, wifPeer]}
        canUpdate
        canCreate
        wifRuntimeEnabled
        hasCompatibleWifIdentity
        onSelectUpstream={onSelectUpstream}
        onCreateAndLinkWif={onCreateAndLinkWif}
        onCreateAndLinkApiKey={onCreateAndLinkApiKey}
      />
    </QueryClientProvider>,
  );
  expect(screen.getByText('No API credit upstreams linked yet.')).toBeTruthy();

  // Opening the picker exposes link + create actions and hides empty well.
  rerender(
    <QueryClientProvider client={qc}>
      <UpstreamLinksSection
        upstream={sub}
        allUpstreams={[sub, apiKeyPeer, wifPeer]}
        canUpdate
        canCreate
        wifRuntimeEnabled
        hasCompatibleWifIdentity
        pickerOpenControlled
        onSelectUpstream={onSelectUpstream}
        onCreateAndLinkWif={onCreateAndLinkWif}
        onCreateAndLinkApiKey={onCreateAndLinkApiKey}
      />
    </QueryClientProvider>,
  );
  expect(screen.queryByText('No API credit upstreams linked yet.')).toBeNull();

  expect(screen.getByText('Linked API credits')).toBeTruthy();
  const panel = await screen.findByTestId('link-api-credits-panel');
  const picker = 'Credit upstream to link';
  expect(await agent.query({ kind: 'select', text: picker })).toEqual([
    expect.objectContaining({ value: apiKeyPeer.id }),
  ]);
  await agent.act([{ ref: picker, action: 'setValue', args: [wifPeer.id] }]);
  expect(within(panel).getByRole('combobox').textContent).toContain(
    'Anthropic WIF Credits',
  );
  expect(calls.some((c) => c.method === 'POST')).toBe(false);
  fireEvent.click(within(panel).getByTestId('confirm-link-upstream-btn'));

  await vi.waitFor(() => {
    expect(
      calls.find(
        (c) =>
          c.method === 'POST' &&
          c.url.endsWith('/admin/v1/upstreams/u-sub-1/links'),
      )?.body,
    ).toEqual({
      target_upstream_id: wifPeer.id,
      relation: 'subscription_credits',
    });
  });

  // Launch WIF and API key create-and-link callbacks.
  fireEvent.click(screen.getByTestId('create-and-link-wif-btn'));
  expect(onCreateAndLinkWif).toHaveBeenCalledWith(sub);
  fireEvent.click(screen.getByTestId('create-and-link-apikey-btn'));
  expect(onCreateAndLinkApiKey).toHaveBeenCalledWith(sub);

  // When WIF runtime/identity is unavailable, WIF CTA stays hidden while API key fallback remains.
  rerender(
    <QueryClientProvider client={qc}>
      <UpstreamLinksSection
        upstream={sub}
        allUpstreams={[sub, wifPeer]}
        canUpdate
        canCreate
        wifRuntimeEnabled={false}
        hasCompatibleWifIdentity={false}
        pickerOpenControlled
        onSelectUpstream={onSelectUpstream}
        onCreateAndLinkWif={onCreateAndLinkWif}
        onCreateAndLinkApiKey={onCreateAndLinkApiKey}
      />
    </QueryClientProvider>,
  );
  expect(screen.queryByTestId('create-and-link-wif-btn')).toBeNull();
  expect(screen.getByTestId('create-and-link-apikey-btn')).toBeTruthy();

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
