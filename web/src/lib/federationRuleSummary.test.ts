import { describe, expect, test } from 'vitest';
import {
  formatTokenTtl,
  middleTruncate,
  normalizeAuthorityUrl,
  shortIssuerHost,
  structuredRuleClaims,
  summarizeRuleClaims,
} from './federationRuleSummary';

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

describe('structuredRuleClaims', () => {
  test('emits typed key-value entries including fallback sub flag', () => {
    expect(
      structuredRuleClaims({
        match_claims: {
          sub_exact: '3a9f.access',
          audiences_any: ['https://proxy.example.test'],
          exact_claims: { sub_type: 'instance' },
          allow_fallback_subject: true,
        },
      }),
    ).toEqual([
      { key: 'sub', value: '3a9f.access' },
      { key: 'aud', value: 'https://proxy.example.test' },
      { key: 'sub_type', value: 'instance' },
      { key: 'fallback sub', value: 'allowed', isFlag: true },
    ]);
  });

  test('returns empty array when no matchers are configured', () => {
    expect(structuredRuleClaims({ match_claims: {} })).toEqual([]);
  });
});

describe('federation display helpers', () => {
  test('middleTruncate keeps short strings intact and elides long strings', () => {
    expect(middleTruncate('short-value', 10, 6)).toBe('short-value');
    expect(
      middleTruncate(
        'ocid1.instance.oc1.phx.anyhqljtv7f4k2ac8x9m3n5p7q1r4s6t8u0v2w4x6y8z0',
        16,
        8,
      ),
    ).toBe('ocid1.instance.o…w4x6y8z0');
  });

  test('shortIssuerHost compacts long GKE paths while preserving host and cluster', () => {
    expect(
      shortIssuerHost(
        'https://container.googleapis.com/v1/projects/runbear-dev/locations/us-east4/clusters/runbear-local',
      ),
    ).toBe('container.googleapis.com/…/runbear-local');
    expect(shortIssuerHost('https://runbear.cloudflareaccess.com')).toBe(
      'runbear.cloudflareaccess.com',
    );
  });

  test('formatTokenTtl formats clean minutes and hours', () => {
    expect(formatTokenTtl(900)).toBe('15m');
    expect(formatTokenTtl(3600)).toBe('1h');
    expect(formatTokenTtl(45)).toBe('45s');
  });

  test('normalizeAuthorityUrl trims trailing slashes', () => {
    expect(normalizeAuthorityUrl('https://identity.oraclecloud.com/')).toBe(
      'https://identity.oraclecloud.com',
    );
  });
});
