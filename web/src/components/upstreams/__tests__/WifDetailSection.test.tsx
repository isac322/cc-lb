import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import { ApiError, type Upstream } from '../../../lib/api';
import { upstreamStatesOf } from '../../../lib/test-utils/upstream-states';
import { WifDetailSection } from '../WifDetailSection';

const mutateAsync = vi.fn();
vi.mock(
  '@tanstack/react-router',
  () => import('../../../lib/test-utils/router'),
);

let shown: Upstream[] = [];
vi.mock('../../../lib/hooks/useUpstreamStates', () => ({
  useUpstreamStates: () => upstreamStatesOf(shown),
}));

vi.mock('../../../lib/queries', () => ({
  useWifRecheck: () => ({ isPending: false, mutateAsync }),
  useUpdateUpstream: () => ({ isPending: false, mutateAsync: vi.fn() }),
  useUpstreamCatalog: () => ({}),
}));
vi.mock('../EndpointRow', () => ({ EndpointRow: () => null }));

afterEach(() => {
  cleanup();
  mutateAsync.mockReset();
});

const upstream: Upstream = {
  id: 'synthetic-wif',
  kind: 'anthropic_api_key',
  credential_mode: 'wif',
  name: 'Synthetic WIF',
  enabled: true,
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  base_url: null,
  spec_revision: 1,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
  wif_config: {
    version: 1,
    identity_id: 'synthetic-identity',
    exchange: {
      kind: 'anthropic_rfc7523',
      federation_rule_id: 'fdrl_TestUsage',
      organization_id: 'org_test',
      service_account_id: 'svac_TestUsage',
    },
  },
};

function detail(
  principal: NonNullable<Upstream['wif_principal']>,
  onLinkUsageReports?: () => void,
) {
  return (
    <WifDetailSection
      upstream={{ ...upstream, wif_principal: principal }}
      endpointEditing={false}
      onEndpointEditingChange={vi.fn()}
      onEditWif={vi.fn()}
      onLinkUsageReports={onLinkUsageReports}
    />
  );
}

test('renders the granted scope and named Anthropic principal beside the target', () => {
  render(
    detail({
      scopes: ['org:admin', 'workspace:developer'],
      checked_at_unix_secs: 42,
      service_account: {
        id: 'svac_TestUsage',
        name: 'Usage tests',
        organization_role: 'admin',
      },
      organization: { id: 'org_test', name: 'Example Org' },
      workspace: { id: 'wrkspc_TestUsage', name: 'Default' },
    }),
  );
  expect(screen.getByText('org:admin, workspace:developer')).toBeDefined();
  expect(screen.getByText('Usage tests')).toBeDefined();
  expect(screen.getByText('role admin')).toBeDefined();
  expect(screen.getByText('Example Org')).toBeDefined();
  expect(screen.getByText('Default')).toBeDefined();
  expect(screen.getByTitle('wrkspc_TestUsage')).toBeDefined();
  expect(
    screen.queryByRole('button', { name: 'Finish report setup' }),
  ).toBeNull();
});

test('offers the report-link guide when the granted scope lacks org:admin', () => {
  const open = vi.fn();
  render(
    detail({ scopes: ['workspace:developer'], checked_at_unix_secs: 42 }, open),
  );
  expect(screen.getByText('workspace:developer')).toBeDefined();
  fireEvent.click(screen.getByRole('button', { name: 'Finish report setup' }));
  expect(open).toHaveBeenCalledTimes(1);
  expect(screen.queryByText('Organization')).toBeNull();
});

function checkableDetail(record: Upstream) {
  shown = [record];
  return (
    <WifDetailSection
      upstream={record}
      canRecheck
      endpointEditing={false}
      onEndpointEditingChange={vi.fn()}
      onEditWif={vi.fn()}
    />
  );
}

test('a refused token exchange says what to check, with the server code behind Details', () => {
  const { rerender } = render(
    checkableDetail({
      ...upstream,
      status: {
        ...upstream.status,
        last_apply_error: 'wif_reconfiguration_required',
      },
    }),
  );
  expect(screen.getByText('Exchange refused')).toBeDefined();
  expect(
    screen.getByText(/Ask someone who can edit upstreams|Check the identity/),
  ).toBeDefined();
  expect(
    screen.getByText('wif_reconfiguration_required').closest('details')?.open,
  ).toBe(false);

  rerender(checkableDetail(upstream));
  expect(screen.queryByText('Exchange refused')).toBeNull();
});

test.each(['rejected', 'superseded'] as const)(
  'a %s re-check never shows verification success',
  async (result) => {
    mutateAsync.mockResolvedValue(result);
    render(checkableDetail(upstream));
    fireEvent.click(screen.getByRole('button', { name: 'Re-check' }));
    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain(
      result === 'superseded'
        ? 'Re-check the current configuration'
        : 'Review the identity and provider exchange configuration',
    );
    expect(screen.queryByText(/WIF exchange verified/)).toBeNull();
  },
);

test('a stale response tells the operator to check the current revision', async () => {
  mutateAsync.mockRejectedValue(
    new ApiError(409, 'stale_revision', null, 'conflict'),
  );
  render(checkableDetail(upstream));
  fireEvent.click(screen.getByRole('button', { name: 'Re-check' }));
  expect((await screen.findByRole('alert')).textContent).toContain(
    'Re-check the current configuration',
  );
});

test('verification success does not imply billing recovery', async () => {
  mutateAsync.mockResolvedValue('ok');
  render(checkableDetail(upstream));
  fireEvent.click(screen.getByRole('button', { name: 'Re-check' }));
  expect(await screen.findByText('Billing is not tested.')).toBeDefined();
});
