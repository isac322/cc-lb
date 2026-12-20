import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import { ApiError, type Upstream } from '../../../lib/api';
import { WifDetailSection } from '../WifDetailSection';

const mutateAsync = vi.fn();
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
      canEdit={false}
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
  expect(screen.getByText('org:admin')).toBeDefined();
  expect(screen.getByText('workspace:developer')).toBeDefined();
  expect(screen.getByText('Usage tests · admin')).toBeDefined();
  expect(screen.getByText('Example Org')).toBeDefined();
  expect(screen.getByText('Default')).toBeDefined();
  expect(screen.getByText('wrkspc_TestUsage')).toBeDefined();
  expect(
    screen.queryByRole('button', { name: 'Add org:admin for usage reports' }),
  ).toBeNull();
});

test('offers the report-link guide when the granted scope lacks org:admin', () => {
  const open = vi.fn();
  render(
    detail({ scopes: ['workspace:developer'], checked_at_unix_secs: 42 }, open),
  );
  expect(screen.getByText('workspace:developer')).toBeDefined();
  fireEvent.click(
    screen.getByRole('button', { name: 'Add org:admin for usage reports' }),
  );
  expect(open).toHaveBeenCalledTimes(1);
  expect(screen.queryByText('Organization')).toBeNull();
});

function checkableDetail(record: Upstream) {
  return (
    <WifDetailSection
      upstream={record}
      canEdit={false}
      canRecheck
      endpointEditing={false}
      onEndpointEditingChange={vi.fn()}
      onEditWif={vi.fn()}
    />
  );
}

test('explains terminal WIF authentication and disabled routing without raw reason codes', () => {
  const { rerender } = render(
    checkableDetail({
      ...upstream,
      enabled: false,
      status: {
        ...upstream.status,
        last_apply_error: 'wif_reconfiguration_required',
      },
    }),
  );
  expect(screen.getByText('WIF needs reconfiguration')).toBeDefined();
  expect(screen.getByText(/rejected the token exchange/)).toBeDefined();
  expect(
    screen.getByText(/disabled and does not receive traffic/),
  ).toBeDefined();
  expect(screen.queryByText('wif_reconfiguration_required')).toBeNull();

  rerender(checkableDetail(upstream));
  expect(screen.queryByText('WIF needs reconfiguration')).toBeNull();
  expect(screen.queryByText(/does not receive traffic/)).toBeNull();
  expect(screen.queryByText('Configured')).toBeNull();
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
  expect((await screen.findByRole('status')).textContent).toContain(
    'WIF exchange verified. This check does not confirm billing recovery.',
  );
});
