import { describe, expect, test } from 'vitest';
import { API_KEY_ACCESS_NOT_CHECKED, type ApiKeyAccess } from '../../lib/api';
import { apiKeyNoticeOf, apiKeyUsable } from './ApiKeyNotice';

const OK: ApiKeyAccess = {
  verified: true,
  checked_at_unix_secs: 1_700_000_000,
  key_class: 'workspace_bound',
  inference: 'ok',
  workspace: { mode: 'bound', id: 'wrkspc_01x' },
  workspace_list: 'not_applicable',
  usage_report: 'not_applicable',
  key_type: 'workspace',
  last_error: null,
};

describe('apiKeyNoticeOf', () => {
  test('first match wins: rejected, never checked, then check failed', () => {
    expect(apiKeyNoticeOf(null)).toBeNull();
    expect(apiKeyNoticeOf(OK)).toBeNull();
    expect(
      apiKeyNoticeOf({ ...OK, verified: false, inference: 'denied' }),
    ).toBe('rejected');
    expect(
      apiKeyNoticeOf({
        ...API_KEY_ACCESS_NOT_CHECKED,
        inference: 'denied',
      }),
    ).toBe('rejected');
    expect(apiKeyNoticeOf(API_KEY_ACCESS_NOT_CHECKED)).toBe('never_checked');
    expect(apiKeyNoticeOf({ ...OK, verified: false })).toBe('check_failed');
  });
});

describe('apiKeyUsable', () => {
  test('only a verified, non-rejected key is usable', () => {
    expect(apiKeyUsable(null)).toBe(false);
    expect(apiKeyUsable(OK)).toBe(true);
    // s19: verified snapshot whose inference was denied.
    expect(apiKeyUsable({ ...OK, inference: 'denied' })).toBe(false);
    expect(apiKeyUsable(API_KEY_ACCESS_NOT_CHECKED)).toBe(false);
  });
});
