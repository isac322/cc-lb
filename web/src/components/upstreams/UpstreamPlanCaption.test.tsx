import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, test } from 'vitest';
import type { Upstream } from '../../lib/queries';
import { UpstreamPlanCaption } from './UpstreamPlanCaption';

const upstream = (kind: Upstream['kind']): Upstream => ({
  id: 'example-upstream',
  name: 'Example upstream',
  kind,
  enabled: true,
  spec_revision: 1,
  base_url: null,
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
});

afterEach(cleanup);

describe('provider plan captions', () => {
  test.each([
    [
      'anthropic_oauth',
      {
        organization_metadata: {
          organization_type: 'claude_max',
          rate_limit_tier: 'default_claude_max_20x',
        },
      },
      'Claude Ultra',
    ],
    [
      'anthropic_oauth',
      {
        organization_metadata: {
          organization_type: 'claude_max',
          rate_limit_tier: 'default_claude_max_5x',
        },
      },
      'Claude Max',
    ],
    [
      'anthropic_oauth',
      {
        organization_metadata: {
          organization_type: 'claude_ultra',
          rate_limit_tier: 'default_claude_ultra',
        },
      },
      'Claude Ultra',
    ],
    ['openai_oauth', { plan: 'pro' }, 'ChatGPT Pro 200'],
    ['openai_oauth', { plan: 'prolite' }, 'ChatGPT Pro 100'],
    ['openai_oauth', { plan: 'promax' }, 'ChatGPT Pro 500'],
    ['openai_oauth', { plan: 'business' }, 'ChatGPT Business'],
    [
      'gemini_oauth',
      { plan: 'g1-ultra-tier', plan_name: 'Google AI Ultra' },
      'Google AI Ultra',
    ],
    [
      'gemini_oauth',
      { plan: 'future-tier', plan_name: 'Future Google Plan' },
      'Future Google Plan',
    ],
    [
      'anthropic_oauth',
      {
        organization_metadata: {
          organization_type: 'future_plan',
          rate_limit_tier: null,
        },
      },
      'Future Plan',
    ],
    ['openai_oauth', { plan: 'future_plan' }, 'ChatGPT Future Plan'],
    ['openai_oauth', { plan: 'constructor' }, 'ChatGPT Constructor'],
    ['openai_oauth', { plan: '__proto__' }, 'ChatGPT Proto'],
    ['gemini_oauth', { plan: 'future-tier' }, 'Future Tier'],
    ['xai_oauth', { plan: 'supergrok', plan_name: 'SuperGrok' }, 'SuperGrok'],
    [
      'muse_oauth',
      { plan: '1234567890', plan_name: 'Muse Code Power Usage' },
      'Muse Code Power Usage',
    ],
    ['muse_oauth', { plan: '1234567890' }, 'Subscription'],
    ['openai_oauth', null, 'Subscription'],
    ['gemini_oauth', undefined, 'Subscription'],
  ] as const)(
    'renders %s using provider-owned names',
    (kind, metadata, label) => {
      render(
        <UpstreamPlanCaption
          mayReadAccount
          upstream={{ ...upstream(kind), subscription_plan: metadata }}
        />,
      );
      expect(screen.getByText(label)).toBeDefined();
    },
  );

  test.each(['anthropic_api_key', 'openai_api_key', 'gemini_api_key'] as const)(
    'keeps %s independent from subscription metadata',
    (kind) => {
      render(
        <UpstreamPlanCaption
          mayReadAccount
          upstream={{ ...upstream(kind), subscription_plan: { plan: 'pro' } }}
        />,
      );
      expect(screen.getByText('API key')).toBeDefined();
      expect(screen.queryByText('Subscription')).toBeNull();
    },
  );

  test('does not reuse the preceding row’s plan for a different upstream', () => {
    const { rerender } = render(
      <UpstreamPlanCaption
        mayReadAccount
        upstream={{
          ...upstream('openai_oauth'),
          subscription_plan: { plan: 'team' },
        }}
      />,
    );
    expect(screen.getByText('ChatGPT Team')).toBeDefined();
    rerender(
      <UpstreamPlanCaption
        mayReadAccount
        upstream={{ ...upstream('openai_oauth'), id: 'second-account' }}
      />,
    );
    expect(screen.queryByText('ChatGPT Team')).toBeNull();
    expect(screen.getByText('Subscription')).toBeDefined();
  });
});
