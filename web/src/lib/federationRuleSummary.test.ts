import { describe, expect, test } from 'vitest';
import { summarizeRuleClaims } from './federationRuleSummary';

describe('summarizeRuleClaims', () => {
  test('formats all claim matchers in canonical order', () => {
    expect(
      summarizeRuleClaims({
        match_claims: {
          sub_exact: 'system:serviceaccount:workloads:runner',
          sub_prefix: 'system:serviceaccount:workloads:',
          email: 'alice@example.test',
          email_domain: 'example.test',
          groups_any: ['eng', 'platform'],
          audiences_any: ['https://proxy.example.test/app'],
          exact_claims: { env: 'prod', team: 'core' },
        },
      }),
    ).toBe(
      'sub=system:serviceaccount:workloads:runner · sub~system:serviceaccount:workloads:* · email=alice@example.test · @example.test · groups:[eng,platform] · aud:[https://proxy.example.test/app] · env=prod · team=core',
    );
  });

  test('returns fallback label when no claim filters are configured', () => {
    expect(summarizeRuleClaims({ match_claims: {} })).toBe('any valid token');
  });
});
