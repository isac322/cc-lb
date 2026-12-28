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
  FinishUsageReportSetup,
  needsUsageReportScope,
  UsageReportLinkGuide,
  UsageReportSetupProgress,
} from '../UsageReportLink';

const mutateAsync = vi.fn();
vi.mock('../../../lib/queries', () => ({
  useWifRecheck: () => ({ mutateAsync, isPending: false }),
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
  mutateAsync.mockResolvedValue('ok');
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

test('keeps Check now without implicit polling when org:admin is present but SA role is not admin (RPT-2)', async () => {
  const scopeOnlyMember: Upstream = {
    ...granted,
    wif_principal: {
      ...(granted.wif_principal as NonNullable<Upstream['wif_principal']>),
      service_account: {
        id: 'svac_TestAccount',
        name: 'cc-lb',
        organization_role: 'developer',
      },
    },
  };
  render(guide({ upstream: scopeOnlyMember }));
  await settle();
  expect(mutateAsync).not.toHaveBeenCalled();
  expect(screen.getByTestId('usage-link-status').textContent).toContain(
    'The service account still needs the Admin role.',
  );
  const checkNow = screen.getByRole('button', { name: 'Check now' });
  await act(async () => {
    await vi.advanceTimersByTimeAsync(60_000);
  });
  expect(mutateAsync).not.toHaveBeenCalled();
  fireEvent.click(checkNow);
  await settle();
  expect(mutateAsync).toHaveBeenCalledTimes(1);
});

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

test('setup progress counts only live facts', () => {
  const { unmount } = render(
    <>
      <UsageReportSetupProgress upstream={upstream} />
      <FinishUsageReportSetup
        upstream={upstream}
        open={false}
        onOpen={vi.fn()}
      />
    </>,
  );
  // Requests and the Admin role are a real head start; the scope is left.
  expect(screen.getByText(/2 of 3/)).toBeDefined();
  expect(
    screen.getByRole('button', { name: /^Get reported usage, 1 step/ }),
  ).toBeDefined();
  unmount();

  const member: Upstream = {
    ...upstream,
    wif_principal: {
      ...(upstream.wif_principal as NonNullable<Upstream['wif_principal']>),
      service_account: {
        id: 'svac_TestAccount',
        name: 'cc-lb',
        organization_role: 'developer',
      },
    },
  };
  render(
    <>
      <UsageReportSetupProgress upstream={member} />
      <FinishUsageReportSetup upstream={member} open={false} onOpen={vi.fn()} />
    </>,
  );
  expect(screen.getByText(/1 of 3/)).toBeDefined();
  expect(
    screen.getByRole('button', { name: /^Get reported usage, 2 step/ }),
  ).toBeDefined();
});

test('opening the guide gives setup instructions without checking the credential', async () => {
  render(guide({}));
  await settle();
  expect(mutateAsync).not.toHaveBeenCalled();
  // The values to paste: the rule, and only the scope to add (the rule may
  // hold scopes the token lacks, so never a full replacement line).
  expect(
    screen.getByRole('button', { name: 'Copy Federation rule ID' }),
  ).toBeDefined();
  expect(
    screen.getByRole('button', { name: 'Copy Scope to add' }),
  ).toBeDefined();
  expect(screen.getByText('org:admin')).toBeDefined();
  // An Admin service account needs no instruction.
  expect(screen.queryByText(/the Admin role/)).toBeNull();

  await act(async () => {
    await vi.advanceTimersByTimeAsync(300_000);
  });
  expect(mutateAsync).not.toHaveBeenCalled();
});

test('Check now checks once and does not claim the scope was observed', async () => {
  render(guide({}));
  fireEvent.click(screen.getByRole('button', { name: 'Check now' }));
  await settle();
  expect(mutateAsync).toHaveBeenCalledExactlyOnceWith({
    id: 'synthetic-wif',
    signal: expect.any(AbortSignal),
  });
  expect(screen.getByTestId('usage-link-status').textContent).toContain(
    'the org:admin scope is not there yet',
  );
  await act(async () => {
    await vi.advanceTimersByTimeAsync(300_000);
  });
  expect(mutateAsync).toHaveBeenCalledTimes(1);
});

test('closing the guide stops waiting for an explicitly requested check', async () => {
  const result = Promise.withResolvers<string>();
  mutateAsync.mockReturnValueOnce(result.promise);
  const { rerender } = render(guide({}));
  fireEvent.click(screen.getByRole('button', { name: 'Check now' }));
  await settle();
  const [{ signal }] = mutateAsync.mock.calls[0]!;
  rerender(guide({ open: false }));
  expect(signal.aborted).toBe(true);
  await act(async () => {
    await vi.advanceTimersByTimeAsync(60_000);
  });
  expect(mutateAsync).toHaveBeenCalledTimes(1);
});

test('a failed credential check waits for the operator to retry', async () => {
  mutateAsync.mockResolvedValueOnce('rejected');
  render(guide({}));
  fireEvent.click(screen.getByRole('button', { name: 'Check now' }));
  await settle();
  expect(screen.getByRole('alert').textContent).toContain(
    'Review the identity and provider exchange configuration',
  );
  await act(async () => {
    await vi.advanceTimersByTimeAsync(300_000);
  });
  expect(mutateAsync).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByRole('button', { name: 'Check now' }));
  await settle();
  expect(mutateAsync).toHaveBeenCalledTimes(2);
  expect(screen.queryByRole('alert')).toBeNull();
});

test('without Re-check access the guide never calls it', async () => {
  render(guide({ canRecheck: false }));
  await act(async () => {
    await vi.advanceTimersByTimeAsync(60_000);
  });
  expect(mutateAsync).not.toHaveBeenCalled();
  expect(
    screen.getByText(/Someone who may re-check upstreams has to verify/),
  ).toBeDefined();
  expect(screen.queryByRole('button', { name: 'Check now' })).toBeNull();
});

test('a slow report never points a viewer without Re-check at it', async () => {
  render(guide({ canRecheck: false, upstream: granted }));
  await act(async () => {
    await vi.advanceTimersByTimeAsync(90_000);
  });
  const status = screen.getByTestId('usage-link-status').textContent;
  expect(status).toContain('ask someone who may re-check upstreams');
  expect(status).not.toContain('Re-check under Connection');
});

test('success waits for an observed report, however slow', async () => {
  const onOpenChange = vi.fn();
  const { rerender } = render(guide({ onOpenChange }));
  await settle();
  rerender(guide({ onOpenChange, upstream: granted }));
  await settle();
  const status = () => screen.getByTestId('usage-link-status').textContent;
  expect(status()).toContain('Waiting for Anthropic’s first report');
  await act(async () => {
    await vi.advanceTimersByTimeAsync(90_000);
  });
  // The scope is in: no implicit re-check and no premature success.
  expect(mutateAsync).not.toHaveBeenCalled();
  expect(status()).toContain('Re-check under Connection shows why');
  expect(screen.queryByRole('button', { name: 'Done' })).toBeNull();

  rerender(guide({ onOpenChange, upstream: granted, provenance: reported }));
  await settle();
  expect(status()).toContain('Done');
  fireEvent.click(screen.getByRole('button', { name: 'Done' }));
  expect(onOpenChange).toHaveBeenCalledWith(false);
});
