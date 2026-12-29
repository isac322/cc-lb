import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import { ApiError, type Upstream } from '../../../lib/api';
import { upstreamStatesOf } from '../../../lib/test-utils/upstream-states';
import { WifDetailSection } from '../WifDetailSection';

const mutateAsync = vi.fn();
const updateUpstream = vi.fn();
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
  useUpdateUpstream: () => ({ isPending: false, mutateAsync: updateUpstream }),
  useUpstreamCatalog: () => ({}),
}));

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

function checkableDetail(record: Upstream) {
  shown = [record];
  return (
    <WifDetailSection
      upstream={record}
      canRecheck
      endpoint={null}
      onEditWif={vi.fn()}
    />
  );
}

test('a refused token exchange says what to check', () => {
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

test('emptying the project of the reporting scope clears only the project', async () => {
  const record: Upstream = {
    ...upstream,
    kind: 'openai_api_key',
    openai_org_id: 'org-1',
    openai_project_id: 'proj_1',
  };
  render(checkableDetail(record));
  fireEvent.click(
    screen.getByRole('button', { name: 'Edit OpenAI reporting scope' }),
  );
  fireEvent.change(screen.getByLabelText('OpenAI project ID'), {
    target: { value: '' },
  });
  fireEvent.click(screen.getByRole('button', { name: 'Save scope' }));
  await waitFor(() =>
    expect(updateUpstream).toHaveBeenCalledWith({
      id: record.id,
      spec_revision: record.spec_revision,
      body: { openai_org_id: 'org-1', clear_project_id: true },
    }),
  );
});
