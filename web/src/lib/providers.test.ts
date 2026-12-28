import { describe, expect, test } from 'vitest';
import upstreamKinds from './__contract__/upstream_kinds.json';
import vertexHosts from './__contract__/vertex_hosts.json';
import {
  type RequestEventKind,
  RequestEventKindSchema,
  type Upstream,
  type UpstreamKind,
} from './api';
import { intersectProviders } from './previewControls';
import {
  capabilitiesOf,
  defaultEndpointFor,
  inferProviderFromModel,
  installationFromUpstreams,
  isDefaultProviderEndpoint,
  isMissingCredentialError,
  isOAuthUpstreamKind,
  parseProviders,
  providerOf,
  providersForRequestEventKind,
  requestEventKindsForProvider,
  upstreamAuthMode,
  upstreamKindLabel,
  upstreamMatchesAuthFilter,
  vertexBillingUrl,
  vertexHostFor,
} from './providers';

function upstream(
  kind: UpstreamKind,
  enabled = true,
  error: string | null = null,
): Upstream {
  return {
    id: kind,
    name: kind,
    kind,
    enabled,
    base_url: null,
    warmup_enabled: false,
    warmup_dialect_plugin: null,
    spec_revision: 1,
    status: {
      last_apply_error: error,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
  };
}

describe('virtual provider installation', () => {
  test('maps all six credential kinds to three families', () => {
    for (const family of ['anthropic', 'openai', 'gemini'] as const) {
      expect(providerOf(`${family}_oauth`)).toBe(family);
      expect(providerOf(`${family}_api_key`)).toBe(family);
    }
  });
  test('does not mistake loading or failed inventory for an empty installation', () => {
    expect(installationFromUpstreams(undefined).mode).toBe('unknown');
    expect(installationFromUpstreams(undefined, true).mode).toBe('unknown');
    expect(installationFromUpstreams([]).mode).toBe('empty');
  });
  test('counts disabled providers as configured without counting their attention', () => {
    const installation = installationFromUpstreams(
      [
        upstream('anthropic_oauth'),
        upstream('openai_api_key', false, 'Apply failed'),
      ],
      true,
    );
    expect(installation.mode).toBe('multi');
    expect(installation.providers).toEqual(['anthropic', 'openai']);
    expect(installation.counts.openai).toEqual({
      configured: 1,
      enabled: 0,
      attention: 0,
    });
    expect(installation.stale).toBe(true);
    expect(
      installationFromUpstreams([upstream('gemini_oauth', false)]).mode,
    ).toBe('single');
  });
  test('canonicalizes subsets and intersects preview, global scope and local facets', () => {
    expect(parseProviders(undefined)).toBeUndefined();
    expect(parseProviders('openai,anthropic,openai')).toEqual([
      'anthropic',
      'openai',
    ]);
    expect(
      intersectProviders(undefined, ['openai', 'anthropic'], ['openai']),
    ).toEqual(['openai']);
    expect(intersectProviders(['anthropic'], ['gemini'])).toEqual([]);
    expect(intersectProviders(undefined, undefined)).toBeUndefined();
  });
});

describe('Vertex web contracts', () => {
  test('QA-WEB-1 maps every kind to provider, auth mode, label, and capabilities', () => {
    for (const entry of upstreamKinds) {
      const kind = entry.kind as UpstreamKind;
      expect(providerOf(kind)).toBe(entry.provider);
      expect(upstreamAuthMode(kind)).toBe(entry.auth_mode);
      if (kind === 'vertex_api_key' || kind === 'vertex_credential') {
        expect(capabilitiesOf(kind)).toEqual({
          subscriptionQuota: false,
          routingQuota: false,
          quotaHistory: false,
          limitReset: false,
          warmup: false,
          cacheKeepalive: false,
          anthropicBillingNotice: false,
        });
      }
    }
    expect(upstreamKindLabel('vertex_api_key')).toBe('Vertex API key');
    expect(upstreamKindLabel('vertex_credential')).toBe('Vertex credential');
  });

  test('QA-WEB-2 derives hosts from the shared Vertex fixture', () => {
    for (const entry of vertexHosts) {
      expect(vertexHostFor(entry.location)).toBe(entry.host);
    }
    expect(defaultEndpointFor('vertex_api_key', 'us')).toBe(
      'https://aiplatform.us.rep.googleapis.com',
    );
  });

  test('Vertex billing link opens the credits of the upstream project', () => {
    expect(vertexBillingUrl('project-9860b797-ff6a-42bc-bcc')).toBe(
      'https://console.cloud.google.com/billing/credits?project=project-9860b797-ff6a-42bc-bcc',
    );
    expect(vertexBillingUrl('a&b')).toBe(
      'https://console.cloud.google.com/billing/credits?project=a%26b',
    );
    expect(vertexBillingUrl(null)).toBe(
      'https://console.cloud.google.com/billing',
    );
  });

  test('QA-WEB-7 keeps Credential and API key auth filters distinct under Gemini', () => {
    expect(upstreamAuthMode('vertex_api_key')).toBe('api_key');
    expect(upstreamAuthMode('vertex_credential')).toBe('google_credential');
    expect(providerOf('vertex_api_key')).toBe('gemini');
    expect(providerOf('vertex_credential')).toBe('gemini');
  });
});

describe('request event provider taxonomy', () => {
  test.each([
    ['messages', ['anthropic', 'muse']],
    ['count_tokens', ['anthropic', 'openai', 'muse']],
    ['openai_responses', ['openai', 'xai', 'muse']],
    ['gemini_generate_content', ['gemini']],
    ['gemini_count_tokens', ['gemini']],
    ['chat_completions', ['openai', 'gemini', 'xai', 'muse']],
    ['completions', ['anthropic', 'openai']],
    ['embeddings', ['openai', 'gemini']],
    ['moderations', ['openai']],
    ['audio', ['openai', 'xai', 'muse']],
    ['images', ['openai', 'gemini', 'xai', 'muse']],
    ['codex_auxiliary', ['openai']],
    ['gemini_predict', ['gemini']],
    ['models', []],
    ['files', []],
    ['other', []],
    ['renewal', []],
    ['unclassified', []],
  ] as const)('%s maps to %s', (kind, expected) => {
    expect(providersForRequestEventKind(kind)).toEqual(expected);
  });

  test('covers every RequestEventKind exactly once in the table', () => {
    const covered = new Set<RequestEventKind>([
      'messages',
      'count_tokens',
      'openai_responses',
      'gemini_generate_content',
      'gemini_count_tokens',
      'chat_completions',
      'completions',
      'embeddings',
      'moderations',
      'audio',
      'images',
      'codex_auxiliary',
      'gemini_predict',
      'models',
      'files',
      'other',
      'renewal',
      'unclassified',
    ]);
    expect(new Set(RequestEventKindSchema.options)).toEqual(covered);
  });

  test('returns provider-specific endpoint kinds for overview feeds', () => {
    expect(requestEventKindsForProvider('gemini')).toContain('gemini_predict');
    expect(requestEventKindsForProvider('openai')).toEqual(
      expect.arrayContaining([
        'chat_completions',
        'completions',
        'embeddings',
        'images',
        'audio',
        'codex_auxiliary',
      ]),
    );
    expect(requestEventKindsForProvider('xai')).toEqual([
      'openai_responses',
      'chat_completions',
      'images',
      'audio',
    ]);
  });

  test.each([
    ['muse-spark-1.3', 'muse'],
    ['meta/muse-video-2.0', 'muse'],
    ['sam-3.1', 'muse'],
    ['assetgen-pro', 'muse'],
    ['sample-model', null],
    ['claude-sonnet-4-6', 'anthropic'],
    ['grok-4', 'xai'],
  ] as const)('infers the family of model %s as %s', (model, family) => {
    expect(inferProviderFromModel(model)).toBe(family);
  });

  test('recognizes every OAuth credential kind', () => {
    expect(
      (
        ['anthropic_oauth', 'openai_oauth', 'gemini_oauth'] as UpstreamKind[]
      ).map(isOAuthUpstreamKind),
    ).toEqual([true, true, true]);
    expect(
      (
        [
          'anthropic_api_key',
          'openai_api_key',
          'gemini_api_key',
        ] as UpstreamKind[]
      ).map(isOAuthUpstreamKind),
    ).toEqual([false, false, false]);
  });
});

describe('provider capability and display truth', () => {
  test.each([
    ['xai_api_key', 'https://api.x.ai/'],
    ['xai_oauth', 'https://cli-chat-proxy.grok.com/'],
  ] as const)(
    'uses the xAI endpoint and limits subscription capabilities for %s',
    (kind, endpoint) => {
      expect(providerOf(kind)).toBe('xai');
      expect(defaultEndpointFor(kind)).toBe(endpoint);
      expect(capabilitiesOf(kind)).toEqual({
        subscriptionQuota: kind === 'xai_oauth',
        routingQuota: kind === 'xai_oauth',
        quotaHistory: kind === 'xai_oauth',
        limitReset: false,
        warmup: false,
        cacheKeepalive: false,
        anthropicBillingNotice: false,
      });
    },
  );
  test.each(['muse_api_key', 'muse_oauth'] as const)(
    'limits %s to quota, routing, history and warm-up on the Meta endpoint',
    (kind) => {
      const subscription = kind === 'muse_oauth';
      expect(providerOf(kind)).toBe('muse');
      expect(isOAuthUpstreamKind(kind)).toBe(subscription);
      expect(defaultEndpointFor(kind)).toBe('https://api.meta.ai/');
      expect(capabilitiesOf(kind)).toEqual({
        subscriptionQuota: subscription,
        routingQuota: subscription,
        quotaHistory: subscription,
        limitReset: false,
        warmup: subscription,
        cacheKeepalive: false,
        anthropicBillingNotice: false,
      });
    },
  );
  test('exposes warmup for OAuth upstreams but not API keys', () => {
    for (const family of ['anthropic', 'openai', 'gemini', 'muse'] as const) {
      expect(capabilitiesOf(`${family}_oauth`).warmup).toBe(true);
      expect(capabilitiesOf(`${family}_api_key`).warmup).toBe(false);
    }
  });
  test('reports quota capabilities for imported provider subscriptions only', () => {
    expect(capabilitiesOf('anthropic_oauth').subscriptionQuota).toBe(true);
    expect(capabilitiesOf('anthropic_oauth').anthropicBillingNotice).toBe(true);
    expect(capabilitiesOf('anthropic_api_key').subscriptionQuota).toBe(false);
    expect(capabilitiesOf('anthropic_api_key').anthropicBillingNotice).toBe(
      false,
    );
    expect(capabilitiesOf('openai_oauth').subscriptionQuota).toBe(true);
    expect(capabilitiesOf('gemini_oauth').subscriptionQuota).toBe(true);
    expect(capabilitiesOf('openai_api_key').subscriptionQuota).toBe(false);
    expect(capabilitiesOf('gemini_api_key').subscriptionQuota).toBe(false);
  });
  test('reports cache keepalive support by provider capability', () => {
    expect(
      (
        [
          'anthropic_oauth',
          'anthropic_api_key',
          'openai_oauth',
          'openai_api_key',
        ] as UpstreamKind[]
      ).map((kind) => capabilitiesOf(kind).cacheKeepalive),
    ).toEqual([true, true, true, true]);
    expect(
      (['gemini_oauth', 'gemini_api_key'] as UpstreamKind[]).map(
        (kind) => capabilitiesOf(kind).cacheKeepalive,
      ),
    ).toEqual([false, false]);
  });
  test('shows actual provider and credential-specific proxy default endpoints', () => {
    expect(defaultEndpointFor('openai_oauth')).toBe(
      'https://chatgpt.com/backend-api/codex',
    );
    expect(defaultEndpointFor('gemini_oauth')).toBe(
      'https://cloudcode-pa.googleapis.com/v1internal',
    );
    expect(
      isDefaultProviderEndpoint('openai_api_key', 'https://api.openai.com/'),
    ).toBe(true);
    expect(
      isDefaultProviderEndpoint('gemini_api_key', 'https://api.anthropic.com'),
    ).toBe(false);
  });

  test('classifies WIF credential mode across auth filter, labels, and missing-credential errors', () => {
    expect(upstreamMatchesAuthFilter('anthropic_api_key', 'wif', 'wif')).toBe(
      true,
    );
    expect(
      upstreamMatchesAuthFilter('anthropic_api_key', 'api_key', 'wif'),
    ).toBe(false);
    expect(
      upstreamMatchesAuthFilter(
        'anthropic_api_key',
        'api_key',
        'stored_secret',
      ),
    ).toBe(true);
    expect(upstreamKindLabel('vertex_credential', 'wif')).toBe(
      'Vertex Workload identity (WIF)',
    );
    expect(upstreamKindLabel('openai_api_key', 'wif')).toBe(
      'OpenAI Workload identity (WIF)',
    );
    expect(isMissingCredentialError('WIF upstream missing wif_config')).toBe(
      true,
    );
    expect(isMissingCredentialError('WIF token exchange returned 401')).toBe(
      false,
    );
  });
});
