import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import type { Upstream } from '../../../lib/api';
import { WifDetailSection } from '../WifDetailSection';

vi.mock('../../../lib/queries', () => ({
  useRecheckApiKey: () => ({ isPending: false }),
  useUpdateUpstream: () => ({ isPending: false, mutateAsync: vi.fn() }),
  useUpstreamCatalog: () => ({}),
}));
vi.mock('../EndpointRow', () => ({ EndpointRow: () => null }));

afterEach(cleanup);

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
