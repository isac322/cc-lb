import { act, cleanup, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ComponentProps } from 'react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { AuthSessionProvider } from '../../../lib/authSession';
import * as queries from '../../../lib/queries';
import { renderRouted } from '../../../lib/test-utils/routed';
import { upstreamStatesOf } from '../../../lib/test-utils/upstream-states';
import {
  makeFireNowLeaseHeld,
  makeFireNowSuccess,
  makeGeminiWarmupSummary,
  makeOauthUpstream,
  makeWarmupAttempt,
  makeWarmupLane,
  makeWarmupSummary,
} from '../../../lib/test-utils/warmup-fixtures';
import { undoToast } from '../../kit/undoToast';
import { WarmupCardMinimal } from './WarmupCardMinimal';

vi.mock('../../kit/undoToast', () => ({ undoToast: vi.fn() }));

vi.mock('../../../lib/hooks/useUpstreamStates', () => ({
  useUpstreamStates: () => upstreamStatesOf(),
}));

vi.mock('../../../lib/queries', async () => {
  const actual = await vi.importActual<Record<string, unknown>>(
    '../../../lib/queries',
  );
  return {
    ...actual,
    useClearUpstreamWarmupDialectPlugin: vi.fn(),
    useFireNowUpstreamWarmup: vi.fn(),
    usePluginRegistry: vi.fn(),
    useUpdateUpstreamWarmupSettings: vi.fn(),
    useWarmupSummary: vi.fn(),
  };
});

vi.mock('./WarmupHistoryDrawer', () => ({
  WarmupHistoryDrawer: () => null,
}));

const VIEWER: ComponentProps<typeof AuthSessionProvider>['session'] = {
  authority: 'issuer',
  subject: 'viewer',
  kind: 'human',
  provider_id: 'access',
  auth_mode: 'external',
  mode: 'enforce',
  permissions: ['upstreams:read'],
  email: null,
  display_name: null,
  expires_at_unix_secs: null,
  catalog_epoch: 1,
  actor_id: 'viewer-id',
  actor_etag: 2,
  settings_etag: 3,
};

const upstream = makeOauthUpstream();

function makeAttempt(
  overrides: Partial<queries.WarmupAttempt> = {},
): queries.WarmupAttempt {
  return makeWarmupAttempt({ upstream_id: upstream.id, ...overrides });
}

function makeSummary(
  lastAttempt: queries.WarmupAttempt,
  dialectPlugin: queries.WarmupDialectPluginSnapshot | null = null,
): queries.WarmupSummary {
  return makeWarmupSummary(
    [makeWarmupLane({ recent_attempts: [lastAttempt] })],
    {
      upstreamId: upstream.id,
      dialectPlugin,
    },
  );
}

function setSummaryQuery(
  data: queries.WarmupSummary | undefined,
  isPending: boolean,
) {
  vi.mocked(queries.useWarmupSummary).mockReturnValue({
    data,
    isLoading: isPending,
    isPending,
  } as never);
}

function setRegistryPending(isPending: boolean) {
  vi.mocked(queries.usePluginRegistry).mockReturnValue({
    data: isPending ? undefined : { entries: [] },
    isLoading: isPending,
    isPending,
  } as never);
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(queries.useUpdateUpstreamWarmupSettings).mockReturnValue({
    isPending: false,
    mutate: vi.fn(),
    mutateAsync: vi.fn(async () => upstream),
  } as never);
  vi.mocked(queries.useClearUpstreamWarmupDialectPlugin).mockReturnValue({
    isPending: false,
    mutate: vi.fn(),
  } as never);
  vi.mocked(queries.useFireNowUpstreamWarmup).mockReturnValue({
    isPending: false,
    mutateAsync: vi.fn().mockResolvedValue(makeFireNowSuccess()),
  } as never);
  setRegistryPending(false);
  setSummaryQuery(makeSummary(makeAttempt()), false);
});

afterEach(cleanup);

describe('WarmupCardMinimal provider availability', () => {
  test.each(['anthropic_oauth', 'openai_oauth', 'gemini_oauth'] as const)(
    '%s shows an enabled warmup control, status and history',
    (kind) => {
      renderRouted(
        <WarmupCardMinimal upstream={makeOauthUpstream({ kind })} />,
      );

      const toggle = screen.getByRole('switch', { name: 'Warm-up' });
      expect(
        toggle.getAttribute('aria-checked') ??
          String((toggle as HTMLInputElement).checked),
      ).toBe('true');
      expect((toggle as HTMLInputElement).disabled).toBe(false);
      expect(screen.getByTestId('warmup-status-value').textContent).toBe(
        'Healthy',
      );
      expect(screen.getByRole('button', { name: 'History' })).toBeTruthy();
      expect(
        (
          screen.getByRole('button', {
            name: /^Run (now|warm-up)$/,
          }) as HTMLButtonElement
        ).disabled,
      ).toBe(false);
    },
  );

  test.each(['anthropic_api_key', 'openai_api_key', 'gemini_api_key'] as const)(
    '%s has no warmup control',
    (kind) => {
      const plugin = {
        wasm_registry_id: 'unsupported-shape',
        config_set: true,
      };
      setSummaryQuery(makeSummary(makeAttempt(), plugin), false);
      renderRouted(
        <WarmupCardMinimal
          upstream={makeOauthUpstream({ kind, warmup_dialect_plugin: plugin })}
        />,
      );
      expect(
        screen.queryByRole('button', { name: 'View plugin config' }),
      ).toBeNull();
      expect(screen.queryByRole('dialog')).toBeNull();
      expect(screen.queryByTestId('warmup-card')).toBeNull();
      expect(queries.useWarmupSummary).not.toHaveBeenCalled();
    },
  );
});
describe('WarmupCardMinimal current plugin config', () => {
  const configuredPlugin: queries.WarmupDialectPluginSnapshot = {
    wasm_registry_id: 'configured-shape',
    wire_version: 2,
    config_set: true,
  };

  test.each([false, true])(
    'shows only config presence with summary pending=%s',
    (pending) => {
      setSummaryQuery(
        pending ? undefined : makeSummary(makeAttempt(), configuredPlugin),
        pending,
      );
      renderRouted(
        <WarmupCardMinimal
          upstream={makeOauthUpstream({
            warmup_dialect_plugin: configuredPlugin,
          })}
        />,
      );
      expect(screen.getByText('with its own settings')).toBeDefined();
      expect(
        screen.queryByRole('button', { name: 'View plugin config' }),
      ).toBeNull();
    },
  );

  test('without a plugin that fits, the row says None and leads to Plugins', () => {
    renderRouted(<WarmupCardMinimal upstream={upstream} />);

    const row = within(screen.getByTestId('warmup-plugin-row'));
    expect(row.getByText('None')).toBeDefined();
    expect(
      row.getByRole('link', { name: 'Plugins' }).getAttribute('href'),
    ).toMatch(/^\/plugins/);
  });

  test('toggling warm-up omits the configured plugin', async () => {
    const mutateAsync = vi.fn(async () => upstream);
    vi.mocked(queries.useUpdateUpstreamWarmupSettings).mockReturnValue({
      isPending: false,
      mutateAsync,
    } as never);
    renderRouted(
      <WarmupCardMinimal
        upstream={makeOauthUpstream({
          warmup_dialect_plugin: configuredPlugin,
        })}
      />,
    );
    await userEvent
      .setup()
      .click(screen.getByRole('switch', { name: 'Warm-up' }));
    expect(mutateAsync).toHaveBeenCalledWith(
      expect.objectContaining({ body: { warmup_enabled: false } }),
    );
  });
});

test.each(['anthropic_oauth', 'openai_oauth', 'gemini_oauth'] as const)(
  '%s offers only provider-capable warmup shape plugins',
  async (kind) => {
    const providers = ['anthropic', 'openai', 'gemini'] as const;
    const provider = kind.replace('_oauth', '');
    const entries: queries.PluginEntry[] = [
      ...providers,
      'other-provider',
      'response-only',
    ].map((name) => ({
      id: `plugin-${name}`,
      name,
      sha256_hex: 'a'.repeat(64),
      original_filename: `${name}.wasm`,
      description: 'fixture',
      usage: 'fixture',
      hook_metadata: {
        [name === 'other-provider'
          ? 'shape_unknown'
          : name === 'response-only'
            ? `transform_response_${provider}`
            : `shape_${name}`]: {
          wire_version: 2,
          description: 'fixture',
          usage: 'fixture',
          mode: 'active',
        },
      },
      label: null,
      size_bytes: 1,
      refcount: 0,
      revision: 1,
      uploaded_at_unix_secs: 1,
      metadata: null,
      supported_slots: ['shape'],
    }));
    vi.mocked(queries.usePluginRegistry).mockReturnValue({
      data: { entries },
      isPending: false,
    } as never);
    renderRouted(<WarmupCardMinimal upstream={makeOauthUpstream({ kind })} />);
    const user = userEvent.setup();
    await user.click(screen.getByTestId('warmup-plugin-select'));
    expect(await screen.findByRole('option', { name: provider })).toBeTruthy();
    for (const other of providers.filter((name) => name !== provider)) {
      expect(screen.queryByRole('option', { name: other })).toBeNull();
    }
    expect(screen.queryByRole('option', { name: 'response-only' })).toBeNull();
    expect(screen.queryByRole('option', { name: 'other-provider' })).toBeNull();
    await user.click(screen.getByRole('option', { name: provider }));
    expect(
      vi.mocked(queries.useUpdateUpstreamWarmupSettings).mock.results.at(-1)
        ?.value.mutateAsync,
    ).toHaveBeenCalledWith(
      expect.objectContaining({
        body: {
          warmup_dialect_plugin: {
            wasm_registry_id: `plugin-${provider}`,
            config: {},
          },
        },
      }),
    );
  },
);

describe('changing the request plugin', () => {
  const entry = {
    id: 'shape-a',
    name: 'Shape A',
    supported_slots: ['shape'],
    hook_metadata: { shape_anthropic: {} },
  };
  const using = (config_set: boolean) =>
    makeOauthUpstream({
      warmup_dialect_plugin: { wasm_registry_id: 'shape-a', config_set },
    });
  let put: ReturnType<typeof vi.fn>;
  let clear: ReturnType<typeof vi.fn>;
  const choose = async (name: string) => {
    const user = userEvent.setup();
    await user.click(screen.getByTestId('warmup-plugin-select'));
    await user.click(await screen.findByRole('option', { name }));
  };

  beforeEach(() => {
    put = vi.fn(async () => ({ ...upstream, spec_revision: 9 }));
    clear = vi.fn(async () => ({ ...upstream, spec_revision: 9 }));
    vi.mocked(queries.usePluginRegistry).mockReturnValue({
      data: { entries: [entry] },
      isPending: false,
    } as never);
    vi.mocked(queries.useUpdateUpstreamWarmupSettings).mockReturnValue({
      isPending: false,
      mutateAsync: put,
    } as never);
    vi.mocked(queries.useClearUpstreamWarmupDialectPlugin).mockReturnValue({
      isPending: false,
      mutateAsync: clear,
    } as never);
  });

  test('adding applies at once, keeps focus and can be undone', async () => {
    const { rerender } = renderRouted(
      <WarmupCardMinimal upstream={makeOauthUpstream()} />,
    );
    await choose('Shape A');
    await vi.waitFor(() => expect(undoToast).toHaveBeenCalledTimes(1));
    rerender(<WarmupCardMinimal upstream={using(false)} />);
    expect(document.activeElement).toBe(
      screen.getByRole('combobox', { name: 'Request plugin' }),
    );
    vi.mocked(undoToast).mock.lastCall?.[0].onUndo();
    await vi.waitFor(() => expect(clear).toHaveBeenCalled());
    expect(clear).toHaveBeenCalledWith({ id: upstream.id, spec_revision: 9 });
  });

  test('removing applies at once and can be undone', async () => {
    renderRouted(<WarmupCardMinimal upstream={using(false)} />);
    await choose('None, default request');
    await vi.waitFor(() => expect(undoToast).toHaveBeenCalledTimes(1));
    expect(clear).toHaveBeenCalledTimes(1);
    vi.mocked(undoToast).mock.lastCall?.[0].onUndo();
    await vi.waitFor(() => expect(put).toHaveBeenCalled());
    expect(put).toHaveBeenCalledWith(
      expect.objectContaining({
        body: {
          warmup_dialect_plugin: { wasm_registry_id: 'shape-a', config: {} },
        },
      }),
    );
  });

  test('asks first when saved plugin settings would be lost', async () => {
    renderRouted(<WarmupCardMinimal upstream={using(true)} />);
    await choose('None, default request');
    const dialog = await screen.findByRole('alertdialog');
    expect(clear).not.toHaveBeenCalled();
    await userEvent
      .setup()
      .click(within(dialog).getByRole('button', { name: 'Remove plugin' }));
    await vi.waitFor(() => expect(clear).toHaveBeenCalledTimes(1));
    expect(undoToast).not.toHaveBeenCalled();
  });
});

describe('WarmupCardMinimal last run', () => {
  test.each([
    [makeAttempt(), 'Worked', null],
    [
      makeAttempt({
        status: 'transient_failure',
        reason: 'upstream_5xx',
        http_status: 503,
      }),
      'Failed, will retry',
      'provider server error (5xx)',
    ],
    [
      makeAttempt({
        status: 'permanent_failure',
        reason: 'auth_failed',
        http_status: 401,
      }),
      'Failed',
      'sign-in rejected (401)',
    ],
    [
      makeAttempt({ status: 'skipped', reason: 'upstream_disabled' }),
      'Skipped',
      'upstream turned off',
    ],
  ])('says how the last run ended and why', (attempt, outcome, reason) => {
    setSummaryQuery(makeSummary(attempt), false);
    renderRouted(<WarmupCardMinimal upstream={upstream} />);
    const lastRun = within(
      screen.getByTestId('warmup-last').parentElement as HTMLElement,
    );
    expect(lastRun.getByText(outcome)).toBeDefined();
    if (reason)
      expect(
        lastRun.getByText(new RegExp(reason.replace(/[()]/g, '\\$&'))),
      ).toBeDefined();
  });

  test('without a run it says Never', () => {
    setSummaryQuery(
      makeWarmupSummary([makeWarmupLane()], { upstreamId: upstream.id }),
      false,
    );
    renderRouted(
      <WarmupCardMinimal
        upstream={makeOauthUpstream({ last_warmup_at_unix_secs: null })}
      />,
    );
    expect(
      within(screen.getByTestId('warmup-last')).getByText('Never'),
    ).toBeDefined();
  });

  test('a role that may not change upstreams can neither run nor switch it', () => {
    renderRouted(
      <AuthSessionProvider session={VIEWER} refreshSession={async () => {}}>
        <WarmupCardMinimal upstream={upstream} />
      </AuthSessionProvider>,
    );
    // Reachable, so that the reason can be read by keyboard.
    expect(
      screen
        .getByRole('button', { name: 'Run now' })
        .getAttribute('aria-disabled'),
    ).toBe('true');
    expect(screen.getByText('Your role cannot run a warm-up.')).toBeDefined();
    expect(
      screen.getByRole<HTMLButtonElement>('switch', { name: 'Warm-up' })
        .disabled,
    ).toBe(true);
  });
});

const gemini = makeOauthUpstream({ kind: 'gemini_oauth' });

function failure(
  lane: queries.WarmupLane,
  status: 'transient_failure' | 'permanent_failure',
): queries.WarmupAttempt {
  return makeAttempt({
    id: `${lane}-${status}`,
    lane,
    status,
    reason: status === 'permanent_failure' ? 'auth_failed' : 'upstream_5xx',
    http_status: status === 'permanent_failure' ? 401 : 503,
  });
}

function success(lane: queries.WarmupLane): queries.WarmupAttempt {
  return makeAttempt({ id: `${lane}-success`, lane });
}

describe('WarmupCardMinimal lanes', () => {
  test.each([
    ['warm-up', { warmup_enabled: false }],
    ['the upstream', { enabled: false }],
  ])('promises no next run while %s is off', (_, off) => {
    renderRouted(<WarmupCardMinimal upstream={makeOauthUpstream(off)} />);

    expect(screen.getByTestId('warmup-last').textContent).toContain('Worked');
    expect(screen.queryByText('Next run')).toBeNull();
  });

  test('a single-lane upstream keeps the plain Next run / Last run grid', () => {
    renderRouted(<WarmupCardMinimal upstream={upstream} />);

    expect(screen.queryByTestId('warmup-lanes')).toBeNull();
    expect(screen.getByTestId('warmup-next-value')).toBeTruthy();
    expect(screen.getByTestId('warmup-last').textContent).toContain('Worked');
    expect(screen.queryByText('Gemini models')).toBeNull();
    expect(screen.queryByText('Claude and GPT-OSS models')).toBeNull();
  });

  test('Gemini renders one row per model group with its own windows and runs', () => {
    setSummaryQuery(
      makeGeminiWarmupSummary({
        upstreamId: gemini.id,
        primary: { recent_attempts: [success('primary')] },
        thirdParty: {
          recent_attempts: [failure('third_party', 'transient_failure')],
        },
      }),
      false,
    );
    renderRouted(<WarmupCardMinimal upstream={gemini} />);

    const primaryRow = screen.getByTestId('warmup-lane-primary');
    const thirdRow = screen.getByTestId('warmup-lane-third_party');
    expect(within(primaryRow).getByText('Gemini models')).toBeTruthy();
    expect(
      within(thirdRow).getByText('Claude and GPT-OSS models'),
    ).toBeTruthy();
    expect(within(primaryRow).getByText('5-hour limit')).toBeTruthy();
    expect(within(primaryRow).getByText('Weekly limit')).toBeTruthy();
    expect(within(thirdRow).getByText('5-hour limit')).toBeTruthy();
    expect(within(thirdRow).getByText('Weekly limit')).toBeTruthy();
    expect(screen.getByTestId('warmup-last-primary').textContent).toContain(
      'Worked',
    );
    expect(screen.getByTestId('warmup-last-third_party').textContent).toContain(
      'Failed, will retry',
    );
    expect(screen.getByTestId('warmup-next-value-primary')).toBeTruthy();
    expect(screen.getByTestId('warmup-next-value-third_party')).toBeTruthy();
    // The single-lane grid is replaced, not duplicated.
    expect(screen.queryByTestId('warmup-last')).toBeNull();
  });

  test('only the windows the account reports get a swatch', () => {
    setSummaryQuery(
      makeGeminiWarmupSummary({
        upstreamId: gemini.id,
        primary: { target_windows: ['gemini_7d'] },
      }),
      false,
    );
    renderRouted(<WarmupCardMinimal upstream={gemini} />);

    const primaryRow = screen.getByTestId('warmup-lane-primary');
    expect(within(primaryRow).getByText('Weekly limit')).toBeTruthy();
    expect(within(primaryRow).queryByText('5-hour limit')).toBeNull();
  });

  test('an ineligible lane says so and leaves the badge alone', () => {
    setSummaryQuery(
      makeGeminiWarmupSummary({
        upstreamId: gemini.id,
        primary: { recent_attempts: [success('primary')] },
        thirdParty: {
          eligible: false,
          ineligible_reason: 'profile_unsupported',
          target_windows: [],
          next_scheduled_at_unix_secs: null,
          recent_attempts: [failure('third_party', 'permanent_failure')],
        },
      }),
      false,
    );
    renderRouted(<WarmupCardMinimal upstream={gemini} />);

    const thirdRow = screen.getByTestId('warmup-lane-third_party');
    expect(thirdRow.textContent).toContain('not reported by this account');
    expect(within(thirdRow).queryByText('Next run')).toBeNull();
    expect(screen.getByTestId('warmup-status-value').textContent).toBe(
      'Healthy',
    );
  });

  test.each([
    [['Healthy', 'Degraded'], 'Retrying'],
    [['Down', 'Degraded'], 'Failing'],
    [['Pending', 'Healthy'], 'Healthy'],
    [['Pending', 'Pending'], 'Not run yet'],
    [['Idle', 'Pending'], 'Idle'],
    [['Healthy', 'Healthy'], 'Healthy'],
  ] as const)('lanes %j read %s beside the title', (states, expected) => {
    const attemptsFor = (
      lane: queries.WarmupLane,
      state: (typeof states)[number],
    ): queries.WarmupAttempt[] => {
      switch (state) {
        case 'Healthy':
          return [success(lane)];
        case 'Degraded':
          return [failure(lane, 'transient_failure')];
        case 'Down':
          return [failure(lane, 'permanent_failure')];
        case 'Idle':
          return [
            makeAttempt({
              id: `${lane}-skip`,
              lane,
              status: 'skipped',
              reason: 'quota_group_unavailable',
            }),
          ];
        case 'Pending':
          return [];
      }
    };
    setSummaryQuery(
      makeGeminiWarmupSummary({
        upstreamId: gemini.id,
        primary: { recent_attempts: attemptsFor('primary', states[0]) },
        thirdParty: {
          recent_attempts: attemptsFor('third_party', states[1]),
        },
      }),
      false,
    );
    renderRouted(<WarmupCardMinimal upstream={gemini} />);

    expect(screen.getByTestId('warmup-status-value').textContent).toBe(
      expected,
    );
  });

  test('each failing model group says why', () => {
    setSummaryQuery(
      makeGeminiWarmupSummary({
        upstreamId: gemini.id,
        primary: { recent_attempts: [failure('primary', 'permanent_failure')] },
        thirdParty: {
          recent_attempts: [failure('third_party', 'transient_failure')],
        },
      }),
      false,
    );
    renderRouted(<WarmupCardMinimal upstream={gemini} />);
    expect(
      screen.getByTestId('warmup-last-primary').parentElement?.textContent,
    ).toContain('sign-in rejected (401)');
    expect(
      screen.getByTestId('warmup-last-third_party').parentElement?.textContent,
    ).toContain('provider server error (5xx)');
  });

  test('an empty lanes array renders the plain grid without crashing', () => {
    setSummaryQuery(makeWarmupSummary([], { upstreamId: upstream.id }), false);
    renderRouted(
      <WarmupCardMinimal
        upstream={makeOauthUpstream({ last_warmup_at_unix_secs: null })}
      />,
    );

    expect(screen.getByTestId('warmup-next-value').textContent).toContain(
      'Not scheduled',
    );
    expect(screen.getByTestId('warmup-last').textContent).toContain('Never');
    expect(screen.getByTestId('warmup-status-value').textContent).toBe(
      'Not run yet',
    );
  });
});

describe('WarmupCardMinimal fire now lanes', () => {
  function fireMock() {
    return vi.mocked(queries.useFireNowUpstreamWarmup).mock.results.at(-1)
      ?.value.mutateAsync as ReturnType<typeof vi.fn>;
  }

  test('a single-lane upstream fires once without a lane and shows no model group control', async () => {
    const user = userEvent.setup();
    renderRouted(<WarmupCardMinimal upstream={upstream} />);

    await user.click(
      screen.getByRole('button', { name: /^Run (now|warm-up)$/ }),
    );
    const dialog = await screen.findByRole('alertdialog');
    expect(
      within(dialog).queryByRole('radiogroup', { name: 'Model group' }),
    ).toBeNull();
    await user.click(
      within(dialog).getByRole('button', { name: /^Run (now|warm-up)$/ }),
    );

    expect(fireMock().mock.calls).toEqual([
      [{ id: upstream.id, lane: undefined }],
    ]);
  });

  test('Gemini defaults to Both and fires one request per eligible lane', async () => {
    setSummaryQuery(makeGeminiWarmupSummary({ upstreamId: gemini.id }), false);
    const user = userEvent.setup();
    renderRouted(<WarmupCardMinimal upstream={gemini} />);

    await user.click(
      screen.getByRole('button', { name: /^Run (now|warm-up)$/ }),
    );
    const dialog = await screen.findByRole('alertdialog');
    const group = within(dialog).getByRole('radiogroup', {
      name: 'Model group',
    });
    expect(
      within(group)
        .getByRole('radio', { name: 'Both' })
        .getAttribute('aria-checked'),
    ).toBe('true');
    expect(within(group).getByRole('radio', { name: 'Gemini' })).toBeTruthy();
    expect(
      within(group).getByRole('radio', { name: 'Claude and GPT-OSS' }),
    ).toBeTruthy();
    await user.click(
      within(dialog).getByRole('button', { name: /^Run (now|warm-up)$/ }),
    );

    expect(fireMock().mock.calls).toEqual([
      [{ id: gemini.id, lane: 'primary' }],
      [{ id: gemini.id, lane: 'third_party' }],
    ]);
  });

  test.each(['resolved', 'rejected'] as const)(
    'both fire buttons stay disabled until the earlier lane request is %s',
    async (firstOutcome) => {
      setSummaryQuery(
        makeGeminiWarmupSummary({ upstreamId: gemini.id }),
        false,
      );
      const {
        promise: primary,
        resolve: resolvePrimary,
        reject: rejectPrimary,
      } = Promise.withResolvers<queries.FireNowResponse>();
      const { promise: thirdParty, resolve: resolveThirdParty } =
        Promise.withResolvers<queries.FireNowResponse>();
      const mutateAsync = vi.fn(({ lane }: { lane?: queries.WarmupLane }) =>
        lane === 'primary' ? primary : thirdParty,
      );
      vi.mocked(queries.useFireNowUpstreamWarmup).mockReturnValue({
        // The latest mutation can be idle while an earlier one is still pending.
        isPending: false,
        mutateAsync,
      } as never);
      const user = userEvent.setup();
      renderRouted(<WarmupCardMinimal upstream={gemini} />);

      const headerButton = screen.getByTestId('warmup-fire-now');
      await user.click(headerButton);
      const dialog = await screen.findByRole('alertdialog');
      const confirmButton = within(dialog).getByRole('button', {
        name: /^Run (now|warm-up)$/,
      });
      await user.click(confirmButton);

      expect(mutateAsync).toHaveBeenCalledTimes(2);
      expect(headerButton.hasAttribute('disabled')).toBe(true);
      expect(confirmButton.getAttribute('aria-disabled')).toBe('true');

      await act(async () => {
        resolveThirdParty(makeFireNowLeaseHeld('third-party-replica'));
        await thirdParty;
      });
      expect(headerButton.hasAttribute('disabled')).toBe(true);
      expect(confirmButton.getAttribute('aria-disabled')).toBe('true');
      await user.click(confirmButton);
      expect(mutateAsync).toHaveBeenCalledTimes(2);

      await act(async () => {
        if (firstOutcome === 'resolved') {
          resolvePrimary(makeFireNowLeaseHeld('primary-replica'));
        } else {
          rejectPrimary(new Error('Primary warmup failed'));
        }
        await Promise.allSettled([primary]);
      });
      expect(headerButton.hasAttribute('disabled')).toBe(false);
      expect(screen.queryByRole('alertdialog')).toBeNull();
      expect(mutateAsync).toHaveBeenCalledTimes(2);
    },
  );

  test('an explicit lane becoming ineligible blocks confirmation without substituting another lane', async () => {
    setSummaryQuery(makeGeminiWarmupSummary({ upstreamId: gemini.id }), false);
    const user = userEvent.setup();
    const { rerender } = renderRouted(<WarmupCardMinimal upstream={gemini} />);

    await user.click(
      screen.getByRole('button', { name: /^Run (now|warm-up)$/ }),
    );
    const dialog = await screen.findByRole('alertdialog');
    await user.click(
      within(dialog).getByRole('radio', { name: 'Claude and GPT-OSS' }),
    );

    setSummaryQuery(
      makeGeminiWarmupSummary({
        upstreamId: gemini.id,
        thirdParty: {
          eligible: false,
          ineligible_reason: 'quota_group_absent',
        },
      }),
      false,
    );
    rerender(<WarmupCardMinimal upstream={gemini} />);

    const confirmButton = within(dialog).getByRole('button', {
      name: /^Run (now|warm-up)$/,
    });
    expect(confirmButton.hasAttribute('disabled')).toBe(true);
    expect(dialog.textContent).toContain(
      'Claude and GPT-OSS models are no longer available for this account.',
    );
    await user.click(confirmButton);
    expect(fireMock()).not.toHaveBeenCalled();

    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    await user.click(screen.getByTestId('warmup-fire-now'));
    const reopenedDialog = await screen.findByRole('alertdialog');
    expect(
      within(reopenedDialog).queryByText(/no longer available/),
    ).toBeNull();
    await user.click(
      within(reopenedDialog).getByRole('button', {
        name: /^Run (now|warm-up)$/,
      }),
    );
    expect(fireMock().mock.calls).toEqual([
      [{ id: gemini.id, lane: 'primary' }],
    ]);
  });

  test('Both follows eligible lanes when a summary update hides the selector', async () => {
    setSummaryQuery(makeGeminiWarmupSummary({ upstreamId: gemini.id }), false);
    const user = userEvent.setup();
    const { rerender } = renderRouted(<WarmupCardMinimal upstream={gemini} />);

    await user.click(
      screen.getByRole('button', { name: /^Run (now|warm-up)$/ }),
    );
    const dialog = await screen.findByRole('alertdialog');
    setSummaryQuery(
      makeGeminiWarmupSummary({
        upstreamId: gemini.id,
        thirdParty: {
          eligible: false,
          ineligible_reason: 'quota_group_absent',
        },
      }),
      false,
    );
    rerender(<WarmupCardMinimal upstream={gemini} />);

    expect(
      within(dialog).queryByRole('radiogroup', { name: 'Model group' }),
    ).toBeNull();
    const confirmButton = within(dialog).getByRole('button', {
      name: /^Run (now|warm-up)$/,
    });
    expect(confirmButton.hasAttribute('disabled')).toBe(false);
    await user.click(confirmButton);
    expect(fireMock().mock.calls).toEqual([
      [{ id: gemini.id, lane: 'primary' }],
    ]);
  });

  test('choosing one model group fires only that lane', async () => {
    setSummaryQuery(makeGeminiWarmupSummary({ upstreamId: gemini.id }), false);
    const user = userEvent.setup();
    renderRouted(<WarmupCardMinimal upstream={gemini} />);

    await user.click(
      screen.getByRole('button', { name: /^Run (now|warm-up)$/ }),
    );
    const dialog = await screen.findByRole('alertdialog');
    await user.click(
      within(dialog).getByRole('radio', { name: 'Claude and GPT-OSS' }),
    );
    await user.click(
      within(dialog).getByRole('button', { name: /^Run (now|warm-up)$/ }),
    );

    expect(fireMock().mock.calls).toEqual([
      [{ id: gemini.id, lane: 'third_party' }],
    ]);
  });

  test('an ineligible lane is not offered and only the eligible lane fires', async () => {
    setSummaryQuery(
      makeGeminiWarmupSummary({
        upstreamId: gemini.id,
        thirdParty: {
          eligible: false,
          ineligible_reason: 'quota_group_absent',
        },
      }),
      false,
    );
    const user = userEvent.setup();
    renderRouted(<WarmupCardMinimal upstream={gemini} />);

    await user.click(
      screen.getByRole('button', { name: /^Run (now|warm-up)$/ }),
    );
    const dialog = await screen.findByRole('alertdialog');
    expect(
      within(dialog).queryByRole('radiogroup', { name: 'Model group' }),
    ).toBeNull();
    await user.click(
      within(dialog).getByRole('button', { name: /^Run (now|warm-up)$/ }),
    );

    expect(fireMock().mock.calls).toEqual([
      [{ id: gemini.id, lane: 'primary' }],
    ]);
  });

  test('lane outcomes name their lane', async () => {
    setSummaryQuery(makeGeminiWarmupSummary({ upstreamId: gemini.id }), false);
    vi.mocked(queries.useFireNowUpstreamWarmup).mockReturnValue({
      isPending: false,
      mutateAsync: vi.fn(async ({ lane }: { lane?: queries.WarmupLane }) =>
        lane === 'primary'
          ? makeFireNowLeaseHeld('replica-9')
          : { fired: false, reason: 'quota_group_unavailable', lane },
      ),
    } as never);
    const user = userEvent.setup();
    renderRouted(<WarmupCardMinimal upstream={gemini} />);

    await user.click(
      screen.getByRole('button', { name: /^Run (now|warm-up)$/ }),
    );
    const dialog = await screen.findByRole('alertdialog');
    await user.click(
      within(dialog).getByRole('button', { name: /^Run (now|warm-up)$/ }),
    );

    const lease = await screen.findByTestId('warmup-lease-panel');
    expect(lease.dataset.lane).toBe('primary');
    expect(lease.textContent).toContain(
      'Gemini models: Another cc-lb server (replica-9)',
    );
    const error = screen.getByTestId('warmup-error-panel');
    expect(error.dataset.lane).toBe('third_party');
    expect(error.dataset.reason).toBe('quota_group_unavailable');
    expect(error.textContent).toContain('Claude and GPT-OSS models: Skipped');
  });

  test('unmounting after firing clears pending timers before teardown', async () => {
    vi.useFakeTimers();
    const clearTimeoutSpy = vi.spyOn(globalThis, 'clearTimeout');
    const errorSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      const { unmount } = renderRouted(
        <WarmupCardMinimal upstream={upstream} />,
      );
      await act(async () => {
        screen.getByRole('button', { name: /^Run (now|warm-up)$/ }).click();
      });
      const dialog = screen.getByRole('alertdialog');
      await act(async () => {
        within(dialog)
          .getByRole('button', { name: /^Run (now|warm-up)$/ })
          .click();
      });

      const clearsBeforeUnmount = clearTimeoutSpy.mock.calls.length;
      unmount();
      expect(clearTimeoutSpy.mock.calls.length).toBeGreaterThan(
        clearsBeforeUnmount,
      );

      await act(async () => {
        await vi.advanceTimersByTimeAsync(60_000);
      });
      expect(errorSpy).not.toHaveBeenCalled();
    } finally {
      clearTimeoutSpy.mockRestore();
      errorSpy.mockRestore();
      vi.useRealTimers();
    }
  });

  test('preserves toast feedback identifying upstream if another upstream opens while firing', async () => {
    const { toast } = await import('sonner');
    const toastSuccessSpy = vi.spyOn(toast, 'success');
    const errorSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
    const { promise, resolve } =
      Promise.withResolvers<queries.FireNowResponse>();
    vi.mocked(queries.useFireNowUpstreamWarmup).mockReturnValue({
      isPending: false,
      mutateAsync: vi.fn(() => promise),
    } as never);
    try {
      const initialUpstream = makeOauthUpstream({
        name: 'Primary Claude Account',
        warmup_dialect_plugin: {
          wasm_registry_id: 'shape-a',
          config_set: false,
        },
      });
      const updatedUpstream = makeOauthUpstream({
        id: 'another-upstream',
        name: 'Another account',
      });
      const user = userEvent.setup();
      const { rerender } = renderRouted(
        <WarmupCardMinimal upstream={initialUpstream} />,
      );

      await user.click(
        screen.getByRole('button', { name: /^Run (now|warm-up)$/ }),
      );
      const dialog = await screen.findByRole('alertdialog');
      await user.click(
        within(dialog).getByRole('button', { name: /^Run (now|warm-up)$/ }),
      );

      // Another upstream opens and takes this card away.
      rerender(<WarmupCardMinimal upstream={updatedUpstream} />);

      await act(async () => {
        resolve(makeFireNowSuccess());
        await promise;
      });

      expect(toastSuccessSpy).toHaveBeenCalledWith(
        expect.stringContaining('Primary Claude Account'),
        expect.any(Object),
      );
      expect(errorSpy).not.toHaveBeenCalled();
    } finally {
      toastSuccessSpy.mockRestore();
      errorSpy.mockRestore();
    }
  });
});
