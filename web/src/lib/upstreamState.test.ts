import { describe, expect, test } from 'vitest';
import type { QuotaSnapshot, Upstream } from './api';
import { faultNote } from './faultNote';
import type { OAuthReconnectNudge } from './oauthReconnect';
import {
  isNearLimit,
  isServing,
  type UpstreamFaultInput,
  upstreamFaults,
  upstreamLimits,
  upstreamState,
} from './upstreamState';

const NOW = 1_800_000_000;
const HOUR = 3_600;

function upstream(
  kind: Upstream['kind'],
  last_apply_error: string | null = null,
  overrides: Partial<Upstream> = {},
): Upstream {
  return {
    id: 'u',
    name: 'main',
    kind,
    enabled: true,
    spec_revision: 1,
    base_url: null,
    credential_mode: kind.endsWith('_oauth') ? 'oauth' : 'stored_secret',
    warmup_enabled: false,
    warmup_dialect_plugin: null,
    status: {
      last_apply_error,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
    // Valid for hours yet: expiry never explains a stop below.
    oauth_reconnect: { expires_at_unix_secs: NOW + 8 * HOUR },
    ...overrides,
  } as Upstream;
}

const faults = (
  of: Upstream,
  input: Partial<Omit<UpstreamFaultInput, 'upstream'>> = {},
) =>
  upstreamFaults({
    upstream: of,
    nudge: null,
    runtime: undefined,
    billingStop: undefined,
    canReconnect: true,
    canCheck: true,
    nowUnixSecs: NOW,
    formatMoment: () => 'Tue 05:03',
    ...input,
  });

const nudge = (
  reason: OAuthReconnectNudge['reason'],
  tone: OAuthReconnectNudge['tone'] = 'danger',
): OAuthReconnectNudge => ({
  reason,
  tone,
  actionLabel: 'Reconnect',
  expiresAt: null,
});

describe('faults follow the router', () => {
  test.each(['status_400', 'status_401', 'refresh_token_expired'])(
    '%s stops a subscription, with or without the right to read its sign-in',
    (error) => {
      const of = upstream('anthropic_oauth', error);
      for (const input of [{ nudge: nudge('renewal_rejected') }, {}]) {
        const [fault] = faults(of, input);
        expect(fault).toMatchObject({ serving: false, effect: 'Not serving' });
        expect(fault && faultNote(fault, of).tone).toBe('danger');
      }
    },
  );

  test.each(['network', 'status_503', 'storage'])(
    '%s is a passing renewal failure',
    (error) => {
      const of = upstream('openai_oauth', error);
      const [fault] = faults(of);
      expect(fault).toMatchObject({ code: 'refresh_failing', serving: true });
      expect(fault && faultNote(fault, of).tone).toBe('neutral');
    },
  );

  test('a failing renewal stops once the access token has ended', () => {
    const [fault] = faults(
      upstream('openai_oauth', 'network', {
        oauth_reconnect: {
          expires_at_unix_secs: NOW - 60,
        } as Upstream['oauth_reconnect'],
      }),
    );
    expect(fault).toMatchObject({
      serving: false,
      effect: 'Not serving since Tue 05:03',
    });
  });

  test('refused workload identity and Google credentials stop', () => {
    const wif = upstream('anthropic_api_key', 'wif_reconfiguration_required', {
      credential_mode: 'wif',
    });
    expect(faults(wif)[0]).toMatchObject({
      code: 'wif_reconfiguration',
      serving: false,
    });
    const vertex = (error: string) =>
      faults(upstream('vertex_credential', error))[0];
    expect(vertex('vertex_credential_invalid_grant')).toMatchObject({
      code: 'key_rejected',
      serving: false,
    });
    expect(vertex('vertex_credential_timeout')).toMatchObject({
      code: 'key_check_failed',
      serving: null,
    });
  });

  test('a refused API key warns without claiming a stop', () => {
    const of = upstream('anthropic_api_key', null, {
      api_key_access: {
        verified: true,
        checked_at_unix_secs: NOW - HOUR,
        inference: 'denied',
        last_error: 'key_invalid',
      } as Upstream['api_key_access'],
    });
    const [fault] = faults(of);
    expect(fault).toMatchObject({ code: 'key_rejected', serving: null });
    expect(fault && faultNote(fault, of).tone).toBe('warn');
  });

  test('settings the server could not load stop; a stored error alone does not', () => {
    const of = upstream('openai_api_key', 'boom');
    expect(faults(of)[0]).toMatchObject({
      code: 'apply_failed',
      serving: null,
    });
    expect(
      faults(of, { runtime: { status: 'error', last_apply_error: 'boom' } })[0],
    ).toMatchObject({ code: 'apply_failed', serving: false });
  });

  test('an upstream without a key needs one; a turned-off one needs nothing', () => {
    const missing = 'openai api-key upstream missing api_key_ciphertext';
    expect(faults(upstream('openai_api_key', missing))).toMatchObject([
      {
        code: 'credential_missing',
        serving: false,
        action: { label: 'Add key', search: { action: 'reconnect' } },
      },
    ]);
    expect(
      faults(upstream('openai_api_key', missing, { enabled: false })),
    ).toEqual([]);
  });

  test('a role that cannot fix it is told whom to ask, not sent to a dialog', () => {
    const of = upstream('anthropic_oauth', 'status_401');
    const input = { nudge: nudge('renewal_rejected') };
    expect(faults(of, input)[0]).toMatchObject({
      ask: null,
      action: { kind: 'reconnect' },
    });
    expect(faults(of, { ...input, canReconnect: false })[0]).toMatchObject({
      ask: expect.stringContaining('Ask someone who can edit upstreams'),
      action: { kind: 'open' },
    });
  });

  test('a fault leads to the tab that fixes it', () => {
    const of = upstream('openai_api_key');
    const billingStop = {
      kind: 'openai_credit_balance_exhausted',
      observed_at_unix_secs: NOW,
    } as UpstreamFaultInput['billingStop'];
    expect(faults(of, { billingStop })[0]?.action?.search).toEqual({
      selectedId: 'u',
      view: 'usage',
    });
    expect(
      faults(upstream('openai_api_key', 'boom'))[0]?.action?.search,
    ).toEqual({ selectedId: 'u', view: 'setup' });
    expect(
      faults(upstream('anthropic_oauth', 'status_401'), {
        nudge: nudge('renewal_rejected'),
      })[0]?.action?.search,
    ).toEqual({ selectedId: 'u', view: 'setup', action: 'reconnect' });
  });

  test('one stop is enough to not serve; one doubt is enough to not know', () => {
    const serving = (of: Upstream, input = {}) =>
      isServing(upstreamState(of, faults(of, input), []));
    expect(serving(upstream('anthropic_oauth'))).toBe(true);
    expect(serving(upstream('anthropic_oauth', 'status_401'))).toBe(false);
    expect(serving(upstream('openai_api_key', 'boom'))).toBeNull();
    // The router still tries a subscription without a plan when it is the last.
    expect(
      serving(upstream('muse_oauth'), {
        windows: [
          { window: 'muse_5h', disabled_reason: 'subscription_inactive' },
        ],
      }),
    ).toBeNull();
    expect(serving(upstream('anthropic_oauth', null, { enabled: false }))).toBe(
      false,
    );
  });
});

describe('limits', () => {
  const reading = (
    window: QuotaSnapshot['window'],
    used: number,
    observedAt = NOW,
  ) =>
    ({
      window,
      state: 'fresh',
      source: 'api',
      utilization: used,
      resets_at_unix_secs: NOW + 2 * HOUR,
      observed_at_unix_millis: observedAt * 1000,
    }) as QuotaSnapshot;
  const limits = (
    provider: 'anthropic' | 'gemini',
    windows: QuotaSnapshot[],
    maxStalenessSecs = 300,
  ) =>
    upstreamLimits({
      provider,
      windows,
      periodUnknownMeters: [],
      maxStalenessSecs,
      nowUnixSecs: NOW,
      formatMoment: String,
    });
  const near = (windows: QuotaSnapshot[]) =>
    isNearLimit(
      upstreamState(
        upstream('anthropic_oauth'),
        [],
        limits('anthropic', windows),
      ),
    );

  test('nearly full starts at 90 %, whatever the pace', () => {
    expect(near([reading('5h', 0.89)])).toBe(false);
    expect(near([reading('5h', 0.2), reading('7d', 0.9)])).toBe(true);
  });

  test('an old reading is never nearly full', () => {
    expect(near([reading('5h', 0.99, NOW - 301)])).toBe(false);
  });

  test('a Gemini window older than its group is old, even within the limit', () => {
    const [fiveHour, weekly] = limits(
      'gemini',
      [reading('gemini_5h', 0.2, NOW - 200), reading('gemini_7d', 1)],
      300,
    );
    expect(fiveHour?.verdict.kind).toBe('stale');
    expect(weekly?.verdict.kind).toBe('full');
  });
});
