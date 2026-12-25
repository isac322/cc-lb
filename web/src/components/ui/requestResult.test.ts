import { expect, it } from 'vitest';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { REQUEST_ERROR_CODES } from '../../lib/requestErrorCodes';
import {
  hasProviderError,
  isProviderFailure,
  requestResult,
} from './requestResult';

const PROVIDER_CODES = [
  'upstream_4xx',
  'upstream_5xx',
  'upstream_stream_error',
  'client_closed_request',
];
const of = (status: number, error_code: string) =>
  requestResult(
    { status, error_code, _phase: 'final' } as RequestEventWithPhase,
    'openai',
  );

it('tells a session the client ended from a provider failure', () => {
  const ended = {
    status: 101,
    protocol: 'websocket',
    error_code: 'client_closed_request',
    upstream_error_type: 'client_closed_request',
    upstream_error_message: 'The client closed the session while it was idle.',
    _phase: 'final',
  } as RequestEventWithPhase;
  expect(requestResult(ended, 'openai')).toMatchObject({
    kind: 'cancelled',
    label: 'Session ended early',
    short: 'Ended early',
    tone: 'neutral',
  });
  expect(isProviderFailure(ended)).toBe(false);
  expect(hasProviderError(ended)).toBe(false);
});

it('names a Muse Code subscription that refuses another client', () => {
  expect(of(403, 'muse_subscription_requires_muse_code')).toMatchObject({
    label: 'For Muse Code only',
    short: 'Muse Code only',
    tone: 'bad',
  });
});

it('never gives a refusal by cc-lb the row words of the provider', () => {
  const provider = new Set(
    [400, 401, 403, 404, 413, 429, 500, 529].map(
      (status) => of(status, 'upstream_4xx').short,
    ),
  );
  provider.add(of(200, 'upstream_stream_error').short);
  for (const code of REQUEST_ERROR_CODES) {
    if (PROVIDER_CODES.includes(code)) continue;
    for (const status of [400, 401, 403, 404, 429, 503])
      expect(provider, `${code} ${status}`).not.toContain(
        of(status, code).short,
      );
  }
});
