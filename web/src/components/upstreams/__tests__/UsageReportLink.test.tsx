import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { KeyUsageProvenance, Upstream } from '../../../lib/api';
import {
  needsUsageReportScope,
  UsageReportLinkGuide,
} from '../UsageReportLink';

const mutateAsync = vi.fn();
vi.mock('../../../lib/queries', () => ({
  useRecheckApiKey: () => ({ mutateAsync, isPending: false }),
}));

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
      federation_rule_id: 'fdrl_TestRule',
      organization_id: 'org_test',
      service_account_id: 'svac_TestAccount',
    },
  },
  wif_principal: {
    scopes: ['workspace:developer'],
    checked_at_unix_secs: 1,
    service_account: {
      id: 'svac_TestAccount',
      name: 'cc-lb',
      organization_role: 'admin',
    },
  },
};

const estimated: KeyUsageProvenance = {
  source: 'estimated',
  provider: 'anthropic',
  stale: false,
  stopped: false,
  last_reported_unix_secs: null,
  pending_first_report: false,
  attribution: 'service_account',
  workspace: null,
  verified: true,
  key_class: 'unknown',
  fix: 'role_insufficient',
};
const reported: KeyUsageProvenance = {
  ...estimated,
  source: 'reported',
  fix: null,
};
const granted: Upstream = {
  ...upstream,
  wif_principal: {
    ...(upstream.wif_principal as NonNullable<Upstream['wif_principal']>),
    scopes: ['org:admin', 'workspace:developer'],
  },
};

let client: QueryClient;
beforeEach(() => {
  vi.useFakeTimers();
  mutateAsync.mockReset();
  mutateAsync.mockResolvedValue({ verdict: 'ok' });
  client = new QueryClient();
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

function guide(props: {
  open?: boolean;
  upstream?: Upstream;
  provenance?: KeyUsageProvenance;
  canRecheck?: boolean;
  onOpenChange?: (open: boolean) => void;
}) {
  return (
    <QueryClientProvider client={client}>
      <UsageReportLinkGuide
        open={props.open ?? true}
        onOpenChange={props.onOpenChange ?? vi.fn()}
        upstream={props.upstream ?? upstream}
        provenance={props.provenance ?? estimated}
        canRecheck={props.canRecheck ?? true}
      />
    </QueryClientProvider>
  );
}

async function settle() {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(0);
  });
}

test('nudges only Anthropic WIF upstreams whose estimate lacks the scope', () => {
  expect(needsUsageReportScope(upstream, estimated)).toBe(true);
  expect(needsUsageReportScope(upstream, reported)).toBe(false);
  expect(needsUsageReportScope(upstream, { ...estimated, fix: null })).toBe(
    false,
  );
  expect(
    needsUsageReportScope(
      { ...upstream, credential_mode: 'stored_secret' },
      estimated,
    ),
  ).toBe(false);
  expect(needsUsageReportScope(upstream, undefined)).toBe(false);
});

test('opening the dialog checks right away, then on a cadence', async () => {
  render(guide({}));
  await settle();
  expect(mutateAsync).toHaveBeenCalledTimes(1);
  expect(mutateAsync).toHaveBeenCalledWith('synthetic-wif');
  // The values to paste: the rule and only org:admin, never a full scope.
  expect(
    screen.getByRole('button', { name: 'Copy federation rule ID' }),
  ).toBeDefined();
  expect(screen.getByRole('button', { name: 'Copy scope' })).toBeDefined();
  // Endowed progress: an admin service account is already ticked.
  expect(screen.getByText(/cc-lb is Admin/)).toBeDefined();

  await act(async () => {
    await vi.advanceTimersByTimeAsync(10_000);
  });
  expect(mutateAsync).toHaveBeenCalledTimes(2);
});

test('closing the dialog stops checking', async () => {
  const { rerender } = render(guide({}));
  await settle();
  rerender(guide({ open: false }));
  await act(async () => {
    await vi.advanceTimersByTimeAsync(60_000);
  });
  expect(mutateAsync).toHaveBeenCalledTimes(1);
});

test('a hidden tab pauses checks until it is visible again', async () => {
  render(guide({}));
  await settle();
  const visibility = vi
    .spyOn(document, 'visibilityState', 'get')
    .mockReturnValue('hidden');
  await act(async () => {
    await vi.advanceTimersByTimeAsync(60_000);
  });
  expect(mutateAsync).toHaveBeenCalledTimes(1);
  visibility.mockReturnValue('visible');
  await act(async () => {
    await vi.advanceTimersByTimeAsync(1_000);
  });
  expect(mutateAsync).toHaveBeenCalledTimes(2);
  visibility.mockRestore();
});

test('a failed check is shown and retried', async () => {
  mutateAsync.mockRejectedValueOnce(new Error('exchange refused'));
  render(guide({}));
  await settle();
  expect(screen.getByRole('alert').textContent).toContain('exchange refused');
  await act(async () => {
    await vi.advanceTimersByTimeAsync(10_000);
  });
  expect(mutateAsync).toHaveBeenCalledTimes(2);
});

test('without Re-check access the dialog never calls it', async () => {
  render(guide({ canRecheck: false }));
  await act(async () => {
    await vi.advanceTimersByTimeAsync(60_000);
  });
  expect(mutateAsync).not.toHaveBeenCalled();
  expect(screen.getByText(/Ask someone with Re-check access/)).toBeDefined();
});

test('success waits for an observed report, however slow', async () => {
  const onOpenChange = vi.fn();
  const { rerender } = render(guide({ onOpenChange }));
  await settle();
  rerender(guide({ onOpenChange, upstream: granted }));
  await settle();
  expect(screen.getByText('Waiting for the first report…')).toBeDefined();
  await act(async () => {
    await vi.advanceTimersByTimeAsync(90_000);
  });
  // The scope is in: no more re-checks, and no premature success.
  expect(mutateAsync).toHaveBeenCalledTimes(1);
  expect(screen.queryByText('Usage reports linked')).toBeNull();
  expect(screen.getByText(/You can close this/)).toBeDefined();

  rerender(guide({ onOpenChange, upstream: granted, provenance: reported }));
  await settle();
  expect(screen.getByText('Usage reports linked')).toBeDefined();
  fireEvent.click(screen.getByRole('button', { name: 'Done' }));
  expect(onOpenChange).toHaveBeenCalledWith(false);
});
