import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import * as queries from '../../../lib/queries';
import { makeOauthUpstream } from '../../../lib/test-utils/warmup-fixtures';
import { WarmupHistoryDrawer } from './WarmupHistoryDrawer';

vi.mock('../../../lib/queries', async () => {
  const actual = await vi.importActual<Record<string, unknown>>(
    '../../../lib/queries',
  );
  return {
    ...actual,
    useWarmupAttempts: vi.fn(),
  };
});

const upstream = makeOauthUpstream();

function makeAttempt(
  overrides: Partial<queries.WarmupAttempt> = {},
): queries.WarmupAttempt {
  const attemptedAt = Math.floor(Date.now() / 1000);
  return {
    id: 'attempt-1',
    upstream_id: upstream.id,
    lane: 'primary',
    attempted_at_unix_secs: attemptedAt,
    completed_at_unix_secs: attemptedAt + 1,
    scheduled_for_unix_secs: attemptedAt,
    trigger: 'scheduled',
    status: 'success',
    reason: 'cycle_advanced',
    dispatch_kind: 'http',
    http_status: 200,
    cycle_key: attemptedAt,
    expected_cycle_key: attemptedAt,
    idle_secs_since_prev_window: 300,
    replica_id: 'replica-1',
    lease_holder: 'replica-1',
    upstream_spec_revision: 1,
    dialect_plugin: null,
    ...overrides,
  };
}

function setAttemptsQuery(
  attempts: queries.WarmupAttempt[] | undefined,
  isPending: boolean,
) {
  vi.mocked(queries.useWarmupAttempts).mockReturnValue({
    data: attempts
      ? {
          pages: [{ attempts, next_cursor: null }],
          pageParams: [undefined],
        }
      : undefined,
    fetchNextPage: vi.fn(),
    hasNextPage: false,
    isFetchingNextPage: false,
    isLoading: isPending,
    isPending,
  } as never);
}

beforeEach(() => {
  vi.clearAllMocks();
  setAttemptsQuery([makeAttempt()], false);
});

afterEach(() => {
  cleanup();
  document.body.innerHTML = '';
});

test('while loading it offers the filters and claims no result', () => {
  setAttemptsQuery(undefined, true);
  render(
    <WarmupHistoryDrawer open onOpenChange={() => {}} upstream={upstream} />,
  );
  expect(screen.getByRole('dialog', { name: 'Warm-up history' })).toBeDefined();
  expect(screen.getByRole('radio', { name: '24h' })).toBeDefined();
  expect(screen.getByTestId('warmup-attempt-skeleton-list')).toBeDefined();
  expect(screen.queryByText('0 runs')).toBeNull();
  expect(screen.queryByText('No warm-up ran in this range')).toBeNull();
});
