import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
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

function setAttemptsQuery(attempts: queries.WarmupAttempt[] | undefined) {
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
    isLoading: false,
    isPending: false,
  } as never);
}

function renderDrawer() {
  return render(
    <WarmupHistoryDrawer
      open={true}
      onOpenChange={() => {}}
      upstream={upstream}
    />,
  );
}

beforeEach(() => {
  vi.clearAllMocks();
  setAttemptsQuery([makeAttempt()]);
});

afterEach(() => {
  cleanup();
  document.body.innerHTML = '';
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('WarmupHistoryDrawer runs', () => {
  test.each([
    ['success', 'cycle_advanced', 'Worked', 'a new limit window opened'],
    [
      'transient_failure',
      'upstream_5xx',
      'Failed, will retry',
      'provider server error (5xx)',
    ],
    ['permanent_failure', 'auth_failed', 'Failed', 'sign-in rejected (401)'],
    ['skipped', 'upstream_disabled', 'Skipped', 'upstream turned off'],
  ] as const)(
    'a %s run says what happened and why',
    (status, reason, outcome, words) => {
      setAttemptsQuery([makeAttempt({ status, reason })]);
      renderDrawer();
      const row = within(screen.getByRole('list')).getByRole('button');
      expect(row.textContent).toContain(outcome);
      expect(row.textContent).toContain(words);
    },
  );

  test('a run opens with its HTTP status and request plugin, never provider payloads', () => {
    const attempt = {
      ...makeAttempt({
        status: 'permanent_failure',
        reason: 'auth_failed',
        http_status: 401,
        dialect_plugin: {
          wasm_registry_id: 'attempt-shape',
          wire_version: 2,
          config_set: true,
        },
      }),
      error_detail: 'provider-private-detail',
      dialect_plugin_snapshot: { config: { private: 'legacy-config-value' } },
    };
    setAttemptsQuery([attempt]);
    renderDrawer();
    fireEvent.click(within(screen.getByRole('list')).getByRole('button'));
    expect(
      screen.getByRole('heading', { name: 'Failed: sign-in rejected (401)' }),
    ).toBeDefined();
    expect(
      screen.getByText('HTTP status', { selector: 'dt' }).nextElementSibling
        ?.textContent,
    ).toBe('401');
    expect(
      screen.getByText('attempt-shape, wire v2, own settings'),
    ).toBeDefined();
    expect(
      screen.queryByText(/provider-private-detail|legacy-config-value/),
    ).toBeNull();
  });

  test('counts each kind of result as its filter does', () => {
    setAttemptsQuery([
      makeAttempt({ id: 'ok-1' }),
      makeAttempt({ id: 'ok-2' }),
      makeAttempt({
        id: 'perm',
        status: 'permanent_failure',
        reason: 'auth_failed',
      }),
      makeAttempt({
        id: 'trans',
        status: 'transient_failure',
        reason: 'network_error',
      }),
      makeAttempt({
        id: 'skip',
        status: 'skipped',
        reason: 'upstream_disabled',
      }),
    ]);
    renderDrawer();
    expect(screen.getByText('5 runs').parentElement?.textContent).toBe(
      '5 runs in the last 24 hours: 2 worked, 1 will retry, 1 failed, 1 skipped.',
    );
  });
});

describe('WarmupHistoryDrawer lanes', () => {
  function renderLaneDrawer(
    laneFilter: 'all' | queries.WarmupLane,
    onLaneFilterChange = vi.fn(),
  ) {
    render(
      <WarmupHistoryDrawer
        open={true}
        onOpenChange={() => {}}
        upstream={upstream}
        lanes={['primary', 'third_party']}
        laneFilter={laneFilter}
        onLaneFilterChange={onLaneFilterChange}
      />,
    );
    return onLaneFilterChange;
  }

  function lastAttemptsFilters() {
    return vi.mocked(queries.useWarmupAttempts).mock.calls.at(-1)?.[1];
  }

  test('a single-lane upstream has no model group filter and sends no lane', () => {
    renderDrawer();

    expect(
      screen.queryByRole('radiogroup', { name: 'Model group' }),
    ).toBeNull();
    expect(lastAttemptsFilters()?.lane ?? null).toBeNull();
    expect(screen.queryByTestId('warmup-attempt-lane')).toBeNull();
  });

  test('All lists every lane and captions each row with its lane', () => {
    setAttemptsQuery([
      makeAttempt({ id: 'p', lane: 'primary' }),
      makeAttempt({ id: 't', lane: 'third_party' }),
    ]);
    renderLaneDrawer('all');

    const group = screen.getByRole('radiogroup', { name: 'Model group' });
    expect(
      within(group)
        .getByRole('radio', { name: 'All' })
        .getAttribute('aria-checked'),
    ).toBe('true');
    expect(lastAttemptsFilters()?.lane ?? null).toBeNull();
    expect(
      screen.getAllByTestId('warmup-attempt-lane').map((el) => el.textContent),
    ).toEqual([', Gemini', ', Claude and GPT-OSS']);
  });

  test('a selected lane is sent as the lane filter and drops the row caption', () => {
    setAttemptsQuery([makeAttempt({ id: 't', lane: 'third_party' })]);
    renderLaneDrawer('third_party');

    expect(lastAttemptsFilters()).toEqual(
      expect.objectContaining({ lane: 'third_party' }),
    );
    expect(screen.queryByTestId('warmup-attempt-lane')).toBeNull();
  });

  test('choosing a model group reports the new lane filter', () => {
    const onChange = renderLaneDrawer('all');

    fireEvent.click(screen.getByRole('radio', { name: 'Claude and GPT-OSS' }));

    expect(onChange).toHaveBeenCalledWith('third_party');
  });

  test('attempt detail names the model group', () => {
    setAttemptsQuery([makeAttempt({ id: 't', lane: 'third_party' })]);
    renderLaneDrawer('all');

    fireEvent.click(within(screen.getByRole('list')).getByRole('button'));

    expect(screen.getByTestId('warmup-attempt-detail-lane').textContent).toBe(
      'Claude and GPT-OSS models',
    );
  });

  test('a skip names the missing model group', () => {
    setAttemptsQuery([
      makeAttempt({
        id: 's',
        lane: 'third_party',
        status: 'skipped',
        reason: 'quota_group_unavailable',
      }),
    ]);
    renderLaneDrawer('third_party');

    expect(
      within(screen.getByRole('list')).getByText('model group not available'),
    ).toBeTruthy();
  });
});

describe('WarmupHistoryDrawer ranges', () => {
  test('filters rows and requests by range, with a stable cutoff until reopened', async () => {
    const now = 1_800_000_000;
    const clock = vi.spyOn(Date, 'now').mockReturnValue(now * 1000);
    const attempts = [
      makeAttempt({ id: 'recent', attempted_at_unix_secs: now - 60 }),
      makeAttempt({
        id: 'three-days-old',
        attempted_at_unix_secs: now - 3 * 86400,
        http_status: 201,
      }),
      makeAttempt({
        id: 'nine-days-old',
        attempted_at_unix_secs: now - 9 * 86400,
        http_status: 202,
      }),
    ];
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = new URL(
        input instanceof Request ? input.url : String(input),
        'http://localhost',
      );
      const since = url.searchParams.get('since_unix_secs');
      return new Response(
        JSON.stringify({
          attempts: attempts.filter(
            (attempt) =>
              since === null || attempt.attempted_at_unix_secs >= Number(since),
          ),
          next_cursor: null,
        }),
        { headers: { 'Content-Type': 'application/json' } },
      );
    });
    vi.stubGlobal('fetch', fetchMock);
    const actual = await vi.importActual<typeof queries>(
      '../../../lib/queries',
    );
    vi.mocked(queries.useWarmupAttempts).mockImplementation(
      actual.useWarmupAttempts,
    );
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    const drawer = (open: boolean) => (
      <QueryClientProvider client={client}>
        <WarmupHistoryDrawer
          open={open}
          onOpenChange={() => {}}
          upstream={upstream}
        />
      </QueryClientProvider>
    );
    const { rerender } = render(drawer(true));
    const range = screen.getByRole('radiogroup', { name: 'History range' });
    const requestedSince = () => {
      const input = fetchMock.mock.calls.at(-1)?.[0];
      return new URL(String(input), 'http://localhost').searchParams.get(
        'since_unix_secs',
      );
    };
    const rows = () => within(screen.getByRole('list'));

    await waitFor(() => expect(rows().getAllByRole('button')).toHaveLength(1));
    expect(requestedSince()).toBe(String(now - 86400));

    // Unrelated rerenders must not create a fresh query every second.
    clock.mockReturnValue((now + 120) * 1000);
    rerender(drawer(true));
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(
      vi.mocked(queries.useWarmupAttempts).mock.calls.at(-1)?.[1]
        ?.sinceUnixSecs,
    ).toBe(now - 86400);

    fireEvent.click(within(range).getByRole('radio', { name: '7d' }));
    await waitFor(() => expect(rows().getAllByRole('button')).toHaveLength(2));
    expect(requestedSince()).toBe(String(now + 120 - 604800));
    expect(screen.getByText('2 runs')).toBeTruthy();

    fireEvent.click(within(range).getByRole('radio', { name: 'All' }));
    await waitFor(() => expect(rows().getAllByRole('button')).toHaveLength(3));
    expect(requestedSince()).toBeNull();

    fireEvent.click(rows().getAllByRole('button')[2]);
    fireEvent.click(within(range).getByRole('radio', { name: '24h' }));
    await waitFor(() => expect(rows().getAllByRole('button')).toHaveLength(1));
    expect(requestedSince()).toBe(String(now + 120 - 86400));
    expect(
      screen.queryByRole('button', { name: 'Close run details' }),
    ).toBeNull();

    rerender(drawer(false));
    clock.mockReturnValue((now + 240) * 1000);
    rerender(drawer(true));
    await waitFor(() =>
      expect(requestedSince()).toBe(String(now + 240 - 86400)),
    );
  });

  test('a result filter names what it counts', () => {
    setAttemptsQuery([]);
    renderDrawer();
    fireEvent.click(screen.getByRole('radio', { name: 'Failed' }));
    expect(screen.getByText('No failed runs').parentElement?.textContent).toBe(
      'No failed runs in the last 24 hours.',
    );
  });

  test('keeps the existing empty state for a range with no attempts', () => {
    setAttemptsQuery([]);
    renderDrawer();

    fireEvent.click(screen.getByRole('radio', { name: '7d' }));

    expect(screen.getByText('No warm-up ran in this range')).toBeTruthy();
    expect(screen.getByText('No runs')).toBeTruthy();
  });
});
