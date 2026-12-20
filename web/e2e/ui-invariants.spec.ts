import { existsSync, readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { poolUpstreams, subscriptionPreference } from './issue1297Fixture';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';

type FrameKind = 'document' | 'console' | 'split';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const DESIGN_MD_PATH = path.resolve(HERE, '../DESIGN.md');
const ROUTES_DIR = path.resolve(HERE, '../src/routes');

function discoverRouteFiles(): string[] {
  if (!existsSync(ROUTES_DIR)) return [];
  const routes: string[] = [];
  const walk = (dirAbs: string, prefix: string[]) => {
    for (const entry of readdirSync(dirAbs, { withFileTypes: true })) {
      if (entry.name.startsWith('__') || entry.name.startsWith('-')) continue;
      const abs = path.join(dirAbs, entry.name);
      if (entry.isDirectory()) {
        walk(abs, [...prefix, entry.name]);
        continue;
      }
      if (!entry.isFile() || !/\.(?:ts|tsx)$/.test(entry.name)) continue;
      if (/\.(?:test|spec)\.(?:ts|tsx)$/.test(entry.name)) continue;
      const stem = entry.name.replace(/\.(?:ts|tsx)$/, '');
      const parts = [...prefix, ...stem.split('.')].filter(Boolean);
      const last = parts[parts.length - 1];
      if (parts.length === 1 && (last === 'index' || last === 'route')) {
        routes.push('/');
      } else if (last === 'index' || last === 'route') {
        routes.push(`/${parts.slice(0, -1).join('/')}`);
      } else {
        routes.push(`/${parts.join('/')}`);
      }
    }
  };
  walk(ROUTES_DIR, []);
  return Array.from(new Set(routes)).sort();
}

/**
 * Parse the `frames:` YAML map from `web/DESIGN.md` frontmatter without
 * depending on Bun-only globals (Playwright runs under Node).
 */
function loadDeclaredFrames(): Record<string, FrameKind> {
  const md = readFileSync(DESIGN_MD_PATH, 'utf8');
  const fmMatch = md.match(/^---\r?\n([\s\S]*?)\r?\n---/);
  if (!fmMatch) {
    throw new Error('web/DESIGN.md is missing YAML frontmatter');
  }
  const lines = fmMatch[1].split(/\r?\n/);
  const frames: Record<string, FrameKind> = {};
  let inFrames = false;
  for (const line of lines) {
    if (/^frames:\s*$/.test(line)) {
      inFrames = true;
      continue;
    }
    if (inFrames) {
      if (/^\S/.test(line)) break;
      const m = line.match(/^\s+([^:\s]+):\s*(document|console|split)\s*$/);
      if (m) {
        frames[m[1]] = m[2] as FrameKind;
      }
    }
  }
  return frames;
}

const VIEWPORTS = [
  { width: 390, height: 844, docTop: 20, docGutter: 16, consoleTop: 16, tabHeight: 40 },
  { width: 768, height: 900, docTop: 32, docGutter: 32, consoleTop: 24, tabHeight: 36 },
  { width: 1024, height: 900, docTop: 40, docGutter: 40, consoleTop: 24, tabHeight: 36 },
  { width: 1440, height: 900, docTop: 40, docGutter: 40, consoleTop: 24, tabHeight: 36 },
] as const;

interface RouteScenario {
  routeKey: string;
  url: string;
  expectedPath: string;
  readySelector: string;
  expectedScrollPolicy: 'page' | 'panes-from-md' | 'panes-from-lg' | 'panes-always';
}

const ROUTE_SCENARIOS: readonly RouteScenario[] = [
  {
    routeKey: '/',
    url: '/',
    expectedPath: '/',
    readySelector: '[data-testid="multi-provider-overview"]',
    expectedScrollPolicy: 'page',
  },
  {
    routeKey: '/providers/$provider',
    url: '/providers/anthropic',
    expectedPath: '/providers/anthropic',
    readySelector: '[data-testid="overview-top-cluster"]',
    expectedScrollPolicy: 'page',
  },
  {
    routeKey: '/upstreams',
    url: '/upstreams',
    expectedPath: '/upstreams',
    readySelector: '#btn-new-upstream, [data-frame="split"]',
    expectedScrollPolicy: 'panes-always',
  },
  {
    routeKey: '/principals',
    url: '/principals',
    expectedPath: '/principals',
    readySelector: '#btn-new-principal',
    expectedScrollPolicy: 'panes-always',
  },
  {
    routeKey: '/connect',
    url: '/connect',
    expectedPath: '/connect',
    readySelector: '[data-frame="document"] .glass',
    expectedScrollPolicy: 'page',
  },
  {
    routeKey: '/federation',
    url: '/federation?range=7d',
    expectedPath: '/federation',
    readySelector: '[data-testid="federation-split"]',
    expectedScrollPolicy: 'panes-from-lg',
  },
  {
    routeKey: '/logs',
    url: '/logs',
    expectedPath: '/logs',
    readySelector: '[data-frame="console"]',
    expectedScrollPolicy: 'panes-from-md',
  },
  {
    routeKey: '/audit',
    url: '/audit',
    expectedPath: '/audit',
    readySelector: '[data-frame="console"]',
    expectedScrollPolicy: 'panes-from-md',
  },
  {
    routeKey: '/plugins',
    url: '/plugins',
    expectedPath: '/plugins',
    readySelector: '[data-slot="page-tabs"]',
    expectedScrollPolicy: 'page',
  },
  {
    routeKey: '/access',
    url: '/access',
    expectedPath: '/access',
    readySelector: '[data-frame="document"] section',
    expectedScrollPolicy: 'page',
  },
  {
    routeKey: '/settings',
    url: '/settings',
    expectedPath: '/settings',
    readySelector: '[data-frame="document"] section',
    expectedScrollPolicy: 'page',
  },
];

async function installMockAdminApi(page: Page) {
  const now = Math.floor(Date.now() / 1_000);

  const upstreams = poolUpstreams([
    'anthropic_oauth',
    'openai_api_key',
    'gemini_oauth',
    'anthropic_oauth',
    'anthropic_oauth',
    'anthropic_oauth',
    'anthropic_oauth',
    'anthropic_oauth',
    'anthropic_oauth',
    'anthropic_oauth',
    'anthropic_oauth',
    'anthropic_oauth',
  ]);

  const principals = Array.from({ length: 14 }, (_, idx) => ({
    id: `pri-${idx + 1}`,
    name: idx === 0 ? 'isac@runbear.io' : `principal-${String(idx + 1).padStart(2, '0')}`,
    kind: idx % 2 === 0 ? 'human' : 'service',
    enabled: true,
    allowed_models: [],
    allowed_upstreams: [],
    default_limits: [],
    revision: 1,
  }));

  const issuers = Array.from({ length: 14 }, (_, idx) => ({
    id: `iss-${idx + 1}`,
    name: idx === 0 ? 'gke-runbear-local' : idx === 1 ? 'cloudflare-access' : `issuer-${String(idx + 1).padStart(2, '0')}`,
    issuer_url: idx === 1 ? 'https://runbear.cloudflareaccess.com' : `https://idp-${idx + 1}.example.com`,
    audiences: ['https://cc-lb.runbear.io'],
    jwks_uri: null,
    inline_jwks: null,
    proxy_header: idx === 1 ? 'Cf-Access-Jwt-Assertion' : null,
    fallback_subject_claim: null,
    enabled: true,
    revision: 1,
    created_at: now - 86400,
    updated_at: now - 3600,
  }));

  const rules = Array.from({ length: 10 }, (_, idx) => ({
    id: `rule-${idx + 1}`,
    issuer_id: idx < 8 ? issuers[0].id : issuers[1].id,
    name: `mapping-rule-${String(idx + 1).padStart(2, '0')}`,
    mapping_mode: 'explicit_principal',
    target_principal_id: principals[0].id,
    jit_template: null,
    match_claims: {
      sub_exact: `system:serviceaccount:ns-${idx + 1}:runner`,
      groups_any: [],
      audiences_any: [],
      exact_claims: {},
    },
    token_ttl_secs: 900,
    enabled: true,
    revision: 1,
  }));

  const identities = Array.from({ length: 12 }, (_, idx) => ({
    id: `ext-${idx + 1}`,
    principal_id: principals[idx % principals.length].id,
    authority: idx < 8 ? issuers[0].issuer_url : issuers[1].issuer_url,
    subject: `sub-${String(idx + 1).padStart(2, '0')}-a8f2c19d4e7b6a50`,
    last_seen_at: now - 120 * (idx + 1),
  }));

  const signingKeys = [
    {
      kid: 'fed-ed25519-2026-12-01-9f8e7d6c5b4a',
      algorithm: 'EdDSA',
      status: 'active',
      created_at: now - 86400 * 10,
      retired_at: null,
    },
  ];

  const plugins = [subscriptionPreference];

  await page.addInitScript(() => {
    window.localStorage.setItem('cc-lb-admin-token', 'mock-token');
  });

  await page.route('**/admin/**', async (route) => {
    const url = new URL(route.request().url());
    const p = url.pathname;
    const json = (body: unknown) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(body),
      });

    if (p === '/admin/health') return json({ status: 'ok', version: '0.11.0-e2e' });
    if (p === '/admin/v1/auth/session') {
      return json({
        authority: 'e2e',
        subject: 'isac@runbear.io',
        kind: 'human',
        provider_id: 'static',
        email: 'isac@runbear.io',
        display_name: 'E2E Operator',
        expires_at_unix_secs: null,
        auth_mode: 'static_token',
        ...ENROLLED_SESSION_POLICY,
        permissions: ['admin_roles:read', 'admin_role_bindings:read'],
      });
    }
    if (p === '/admin/v1/rbac/roles') return json({ roles: [], catalog: [] });
    if (p === '/admin/v1/rbac/actors') return json({ actors: [] });
    if (p === '/admin/v1/rbac/settings') {
      return json({ mode: 'off', etag: 1, viewer_default_eligible: true, default_role_id: null });
    }
    if (p === '/admin/v1/status') {
      return json({
        status: 'ok',
        version: '0.11.0-e2e',
        git_sha: 'e2e',
        uptime_secs: 1,
        generation: 1,
        build: { rust_version: 'e2e', profile: 'debug', target: 'e2e' },
        upstreams: [],
        public_proxy_url: 'https://cc-lb.runbear.io',
      });
    }
    if (p === '/admin/v1/upstreams' && route.request().method() === 'POST') {
      const payload = (route.request().postDataJSON() ?? {}) as {
        name?: string;
        kind?: (typeof upstreams)[number]['kind'];
        credential_mode?: 'wif' | 'oauth' | 'stored_secret';
      };
      const created: (typeof upstreams)[number] = {
        id: `wif-upstream-${upstreams.length + 1}`,
        name: payload.name ?? 'Anthropic WIF',
        kind: payload.kind ?? 'anthropic_api_key',
        enabled: true,
        base_url: null,
        spec_revision: 1,
        warmup_enabled: false,
        warmup_dialect_plugin: null,
        credential_mode: payload.credential_mode ?? 'wif',
        status: {
          last_apply_error: null,
          last_apply_at_unix_secs: null,
          last_warmup_at_unix_secs: null,
        },
      };
      upstreams.push(created);
      return json(created);
    }
    if (p === '/admin/v1/upstreams') return json({ upstreams });
    if (p === '/admin/v1/upstreams/catalog') {
      return json({
        wif_runtime: {
          enabled: true,
          file_roots_configured: true,
          k8s_token_request_enabled: true,
          cloud_metadata_enabled: true,
          spiffe_socket_enabled: true,
          preflight_supported: true,
          identities: [
            {
              id: 'k8s-private',
              label: 'Private K8s SA',
              kind: 'k8s_token_request',
              target_summary: 'ns: cc-lb · sa: proxy',
              available: true,
              allowed_providers: [],
              compatible_providers: ['anthropic', 'openai', 'gemini', 'vertex'],
              supports_google_direct: false,
              issuer_url: 'https://kubernetes.default.svc.cluster.local',
              jwks_public_hint: false,
              upstream_count: 0,
            },
            {
              id: 'aws-sts',
              label: 'AWS EC2 Role',
              kind: 'aws_sts',
              target_summary: 'AWS STS (us-east-1)',
              available: true,
              allowed_providers: [],
              compatible_providers: ['gemini', 'vertex'],
              supports_google_direct: false,
              upstream_count: 0,
            },
            {
              id: 'azure-mi',
              label: 'Azure Managed Identity',
              kind: 'azure_imds',
              target_summary: 'Managed Identity client_id cid-1',
              available: true,
              allowed_providers: [],
              compatible_providers: ['anthropic', 'openai', 'gemini', 'vertex'],
              supports_google_direct: false,
              issuer_url: 'https://login.microsoftonline.com/tenant-1/v2.0',
              upstream_count: 0,
            },
            {
              id: 'gke-main',
              label: 'GKE Metadata SA',
              kind: 'gcp_metadata',
              target_summary: 'metadata default SA',
              available: true,
              allowed_providers: [],
              compatible_providers: ['anthropic', 'openai', 'gemini', 'vertex'],
              supports_google_direct: true,
              upstream_count: 0,
            },
          ],
        },
        kinds: [
          {
            kind: 'anthropic_oauth',
            provider: 'anthropic',
            default_mode: 'oauth',
            supported_modes: ['oauth'],
            supports_wif: false,
            supports_warmup: false,
            wif_descriptors: [],
          },
          {
            kind: 'anthropic_api_key',
            provider: 'anthropic',
            default_mode: 'stored_secret',
            supported_modes: ['stored_secret', 'wif'],
            supports_wif: true,
            supports_warmup: false,
            wif_descriptors: [
              {
                auth_kind_id: 'anthropic_rfc7523',
                exchange_kinds: ['anthropic_rfc7523'],
                token_endpoint: 'https://api.anthropic.com/v1/oauth/token',
                default_audience: 'https://api.anthropic.com',
                supports_live_websocket: false,
                default_upstream_hosts: ['api.anthropic.com'],
                summary: 'RFC 7523 JWT bearer assertion exchange',
              },
            ],
          },
          {
            kind: 'vertex_api_key',
            provider: 'gemini',
            default_mode: 'stored_secret',
            supported_modes: ['stored_secret', 'wif'],
            supports_wif: true,
            supports_warmup: false,
            wif_descriptors: [],
          },
        ],
      });
    }
    if (p === '/admin/v1/upstreams/wif/inspect-stage1') {
      const body = (route.request().postDataJSON() ?? {}) as {
        identity_id?: string;
        provider?: string;
        exchange_kind?: string;
      };
      const isPrivate = body.identity_id === 'k8s-private';
      const isAzure = body.identity_id === 'azure-mi';
      return json({
        identity_id: body.identity_id ?? 'k8s-private',
        provider: body.provider ?? 'anthropic',
        exchange_kind: body.exchange_kind ?? 'anthropic_rfc7523',
        compatible: true,
        console_url:
          body.provider === 'openai'
            ? 'https://platform.openai.com/settings/organization/security/workload-identity-provider'
            : body.provider === 'vertex'
              ? 'https://console.cloud.google.com/iam-admin/workload-identity-pools'
              : 'https://platform.claude.com/keys/workload-identity',
        console_label:
          body.provider === 'openai'
            ? 'Open OpenAI Console'
            : body.provider === 'vertex'
              ? 'Open Google Cloud Console'
              : 'Open Claude Console',
        probe_ok: true,
        issuer_reachability: isPrivate ? 'private' : 'public',
        requires_custom_audience: isAzure,
        warnings: isPrivate
          ? ['Private cluster: inline JWKS upload required.']
          : [],
        registration_steps: [
          {
            title: isPrivate
              ? 'Step 1 · Issuer (Custom OIDC · Inline keys)'
              : isAzure
                ? 'Step 1 · Microsoft Entra App Registration'
                : 'Step 1 · Issuer',
            action: 'Configure provider trust in the upstream console:',
            fields: [
              {
                label: isAzure ? 'Allowed audiences' : 'Issuer URL',
                value: isAzure
                  ? 'api://00000000-0000-0000-0000-000000000001'
                  : 'https://kubernetes.default.svc.cluster.local',
                copyable: true,
              },
              {
                label: 'Subject',
                value: 'system:serviceaccount:cc-lb:proxy',
                copyable: true,
              },
            ],
            cli_label: isPrivate ? 'Fetch inline JWKS' : null,
            cli_command: isPrivate
              ? 'kubectl get --raw /openid/v1/jwks'
              : null,
            cli_expanded_by_default: isPrivate,
          },
          {
            title: 'Step 2 · Federation rules',
            action: 'Restrict subject & audience:',
            fields: [
              {
                label: 'Audience',
                value: 'https://api.anthropic.com',
                copyable: true,
              },
            ],
            cli_expanded_by_default: false,
          },
        ],
      });
    }
    if (p === '/admin/v1/upstreams/wif/preflight') {
      return json({
        verdict: 'ok',
        detail: 'All 3 WIF verification stages succeeded',
        checked_at: 1700000000,
        stages: {
          stage1: {
            status: 'passed',
            detail: 'Acquired Stage 1 proof',
            summary: 'sub: system:serviceaccount:cc-lb:proxy',
          },
          stage2: {
            status: 'passed',
            detail: 'Federated upstream token minted',
          },
          stage3: {
            status: 'passed',
            detail: 'Upstream probe accepted bearer credential',
          },
        },
      });
    }
    if (p === '/admin/v1/upstreams/limit-resets') return json({ upstreams: [] });
    if (p === '/admin/v1/principals') return json({ principals });
    if (/^\/admin\/v1\/principals\/[^/]+\/keys$/.test(p)) {
      return json({ keys: [] });
    }
    if (/^\/admin\/v1\/principals\/[^/]+\/router-terminal$/.test(p)) {
      return json({ mode: 'default', plugin_id: null });
    }
    if (p === '/admin/v1/federation/issuers') return json({ issuers });
    if (p === '/admin/v1/federation/rules') return json({ rules });
    if (p === '/admin/v1/federation/identities') return json({ identities });
    if (p === '/admin/v1/federation/signing-keys') return json({ signing_keys: signingKeys });
    if (p === '/admin/v1/plugins/registry') return json({ entries: plugins });
    if (/^\/admin\/v1\/plugins\/registry\/[^/]+\/references$/.test(p)) {
      return json({ references: [] });
    }
    if (
      p === '/admin/v1/plugins/default-chains' ||
      p.startsWith('/admin/v1/plugins/defaults/') ||
      /^\/admin\/v1\/principals\/[^/]+\/plugin-chain$/.test(p)
    ) {
      const slot = url.searchParams.get('slot') === 'shape' || p.endsWith('/shape') ? 'shape' : 'router';
      return json({ slot, entries: [], revision: 1 });
    }
    if (p === '/admin/v1/events/histogram') return json({ buckets: [], bucket_secs: 60 });
    if (p === '/admin/v1/events/recent') {
      return json({ events: [], observed: true, count: 0, limit: 50 });
    }
    if (p === '/admin/v1/events/stream') {
      return route.fulfill({
        status: 200,
        contentType: 'text/event-stream',
        body: '',
      });
    }
    if (p === '/admin/v1/events') return json({ events: [], next_cursor: null });
    if (p === '/admin/v1/audit') return json({ entries: [], next_cursor: null });
    if (p === '/admin/v1/config/editor') {
      return json({
        schema: { type: 'object', properties: {} },
        default_config: {},
        file_config: {},
        effective_config: {},
        draft: null,
        revision: 1,
        last_validated_revision: null,
        last_validation: null,
        saved_at_unix_secs: null,
        file: {
          mode: 'read_only',
          path: '/etc/cc-lb/config.toml',
          writable: false,
          fingerprint: null,
          reason: null,
        },
        overrides: [],
      });
    }
    if (p === '/admin/v1/config/history') return json({ entries: [] });
    if (p === '/admin/v1/dashboard/summary') {
      return json({
        range: url.searchParams.get('range') ?? '24h',
        step: 'hour',
        window_start_unix_secs: now - 86400,
        window_end_unix_secs: now,
        totals: {
          request_count: 1,
          input_tokens: 100,
          output_tokens: 20,
          cache_creation_input_tokens: 0,
          cache_read_input_tokens: 0,
          error_count: 0,
          error_rate: 0,
          virtual_cost_micros: 0,
          avg_latency_ms: 10,
        },
        sparkline: { buckets: [] },
        observed: true,
      });
    }
    if (p === '/admin/v1/subscription-quotas/latest') {
      return json({ now_unix_secs: now, max_staleness_secs: 300, upstreams: [] });
    }
    if (p === '/admin/v1/subscription-quotas/pool-history') {
      return json({ now_unix_secs: now, windows: [], credits: null });
    }
    if (p.startsWith('/admin/v1/dashboard/usage')) {
      return json({
        range: url.searchParams.get('range') ?? '24h',
        step: url.searchParams.get('step') ?? 'hour',
        group_by: url.searchParams.get('group_by') ?? 'model',
        window_start_unix_secs: now - 86400,
        window_end_unix_secs: now,
        observed: true,
        series: [],
      });
    }
    if (p.endsWith('/oauth/status')) {
      return json({
        upstream_id: 'fixture-upstream-0',
        kind: 'anthropic_oauth',
        has_credentials: true,
        status: 'active',
        expires_at_unix_secs: now + 3600,
        refresh_token_present: true,
        scopes: [],
      });
    }
    if (p.endsWith('/subscription-metadata')) {
      return json({
        upstream_id: 'fixture-upstream-0',
        subscription_metadata: null,
        organization_metadata: null,
      });
    }
    if (p.endsWith('/warmup')) {
      return json({
        upstream_id: 'fixture-upstream-0',
        dialect_plugin: null,
        lanes: [],
      });
    }
    if (p === '/admin/v1/subscription-quotas/series') {
      return json({
        since_unix_secs: now - 86400,
        until_unix_secs: now,
        bucket_secs: 3600,
        source: 'merged',
        series: [],
      });
    }
    if (p === '/admin/v1/subscription-quotas/credit-history') {
      return json({
        now_unix_secs: now,
        since_unix_secs: now - 7200,
        until_unix_secs: now,
        max_staleness_secs: 300,
        upstreams: [],
        pool: { latest: null, series: [] },
      });
    }
    if (p.includes('/cache-keepalive')) {
      return json({ sessions: [], tasks: [], enabled: false });
    }
    return json({});
  });
}

test('FR2: every route file under web/src/routes/ matches DESIGN.md frames frontmatter and has a geometry scenario', () => {
  const discovered = discoverRouteFiles();
  const declared = loadDeclaredFrames();
  const declaredKeys = Object.keys(declared).sort();
  const scenarioKeys = ROUTE_SCENARIOS.map((s) => s.routeKey).sort();
  expect(declaredKeys, 'DESIGN.md frames must match discovered route files').toEqual(discovered);
  expect(scenarioKeys, 'Playwright ROUTE_SCENARIOS must cover every discovered route').toEqual(discovered);
});

for (const vp of VIEWPORTS) {
  test(`FR1/FR3/FR4/H1/H2/N1: every route satisfies frame geometry at ${vp.width}x${vp.height}`, async ({
    page,
  }) => {
    const declared = loadDeclaredFrames();
    await page.setViewportSize({ width: vp.width, height: vp.height });
    await installMockAdminApi(page);

    for (const scenario of ROUTE_SCENARIOS) {
      await page.goto(scenario.url, { waitUntil: 'domcontentloaded' });
      await expect(page.locator(scenario.readySelector).first()).toBeVisible({
        timeout: 15_000,
      });

      // The fallback Overview also renders the top cluster while the provider
      // inventory loads. Measure the provider frame only after it takes over.
      if (scenario.routeKey === '/providers/$provider') {
        await expect(page.locator('#main-content h1')).toHaveText('Anthropic');
      }

      const expectedFrame = declared[scenario.routeKey];
      const metrics = await page.evaluate(() => {
        const main = document.querySelector('#main-content');
        const frames = main ? Array.from(main.querySelectorAll('[data-frame]')) : [];
        const frame = frames[0] as HTMLElement | undefined;
        const cs = frame ? getComputedStyle(frame) : null;
        const h1s = main ? Array.from(main.querySelectorAll('h1')) : [];
        const header = frame?.querySelector(':scope > header');
        const headerIsSrOnly = header?.classList.contains('sr-only') ?? false;
        const firstVisible = frame
          ? Array.from(frame.children).find((el) => {
              const s = getComputedStyle(el);
              return s.position !== 'absolute' && s.display !== 'none';
            })
          : null;
        return {
          pathname: window.location.pathname,
          frameCount: frames.length,
          frameKind: frame?.getAttribute('data-frame') ?? null,
          scrollPolicy: frame?.getAttribute('data-scroll-policy') ?? null,
          paddingTop: cs ? parseFloat(cs.paddingTop) : null,
          paddingLeft: cs ? parseFloat(cs.paddingLeft) : null,
          paddingRight: cs ? parseFloat(cs.paddingRight) : null,
          maxWidth: cs ? parseFloat(cs.maxWidth) : null,
          frameTop: frame ? frame.getBoundingClientRect().top : null,
          firstVisibleTop: firstVisible ? firstVisible.getBoundingClientRect().top : null,
          headerIsSrOnly,
          h1Count: h1s.length,
          scrollWidth: document.documentElement.scrollWidth,
          innerWidth: window.innerWidth,
          scrollHeight: document.documentElement.scrollHeight,
          innerHeight: window.innerHeight,
        };
      });

      expect(metrics.pathname, `${scenario.routeKey} should not redirect`).toBe(
        scenario.expectedPath,
      );
      expect(metrics.frameCount, `FR1 ${scenario.routeKey} @ ${vp.width}`).toBe(1);
      expect(metrics.frameKind, `FR2 ${scenario.routeKey} @ ${vp.width}`).toBe(
        expectedFrame,
      );
      expect(metrics.scrollPolicy, `S1 ${scenario.routeKey} @ ${vp.width}`).toBe(
        scenario.expectedScrollPolicy,
      );
      expect(metrics.h1Count, `H1 ${scenario.routeKey} @ ${vp.width}`).toBe(1);
      expect(metrics.maxWidth, `FR3 max-w ${scenario.routeKey} @ ${vp.width}`).toBe(1440);
      expect(
        metrics.scrollWidth,
        `N1 overflow ${scenario.routeKey} @ ${vp.width}`,
      ).toBeLessThanOrEqual(metrics.innerWidth + 1);

      if (expectedFrame === 'document') {
        expect(metrics.paddingTop, `FR4 ${scenario.routeKey} @ ${vp.width}`).toBe(vp.docTop);
        expect(metrics.paddingLeft, `FR3 ${scenario.routeKey} @ ${vp.width}`).toBe(vp.docGutter);
        expect(metrics.paddingRight, `FR3 ${scenario.routeKey} @ ${vp.width}`).toBe(vp.docGutter);
        // H2: shell-matching document routes must render `<header class="sr-only">` as direct child with 0px layout offset.
        expect(metrics.headerIsSrOnly, `H2 direct sr-only header ${scenario.routeKey} @ ${vp.width}`).toBe(true);
        expect(metrics.frameTop).not.toBeNull();
        expect(metrics.firstVisibleTop).not.toBeNull();
        expect(
          Math.abs((metrics.firstVisibleTop ?? 0) - ((metrics.frameTop ?? 0) + vp.docTop)),
          `H2 sr-only 0px ${scenario.routeKey} @ ${vp.width}`,
        ).toBeLessThanOrEqual(1);
        if (scenario.expectedScrollPolicy === 'panes-from-lg' && vp.width >= 1024) {
          expect(
            metrics.scrollHeight,
            `S1 fitted document no outer scroll ${scenario.routeKey} @ ${vp.width}`,
          ).toBeLessThanOrEqual(metrics.innerHeight + 1);
        }
      } else if (expectedFrame === 'console') {
        expect(metrics.paddingTop, `FR4 ${scenario.routeKey} @ ${vp.width}`).toBe(vp.consoleTop);
        expect(metrics.paddingLeft, `FR3 ${scenario.routeKey} @ ${vp.width}`).toBe(vp.docGutter);
        expect(metrics.paddingRight, `FR3 ${scenario.routeKey} @ ${vp.width}`).toBe(vp.docGutter);
        expect(metrics.headerIsSrOnly, `H2 direct sr-only header ${scenario.routeKey} @ ${vp.width}`).toBe(true);
        if (vp.width >= 768) {
          expect(
            metrics.scrollHeight,
            `S1 console no outer scroll ${scenario.routeKey} @ ${vp.width}`,
          ).toBeLessThanOrEqual(metrics.innerHeight + 1);
        }
      } else if (expectedFrame === 'split') {
        expect(metrics.paddingTop, `FR4 ${scenario.routeKey} @ ${vp.width}`).toBe(0);
        expect(
          metrics.scrollHeight,
          `S1 split no outer scroll ${scenario.routeKey} @ ${vp.width}`,
        ).toBeLessThanOrEqual(metrics.innerHeight + 1);
      }
    }
  });
}

for (const vp of VIEWPORTS) {
  test(`T1-T5/L1-L2: /plugins and /federation page tab bars match identically at ${vp.width}x${vp.height}`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: vp.width, height: vp.height });
    await installMockAdminApi(page);

    const measureTabBar = async (url: string) => {
      await page.goto(url, { waitUntil: 'domcontentloaded' });
      const slot = page.locator('[data-slot="page-tabs"]');
      await expect(slot).toBeVisible({ timeout: 15_000 });
      return page.evaluate(() => {
        const slotEl = document.querySelector('[data-slot="page-tabs"]') as HTMLElement;
        const barEl = slotEl.firstElementChild as HTMLElement;
        const tablist = slotEl.querySelector('[role="tablist"]') as HTMLElement;
        const link = slotEl.querySelector('a') as HTMLElement;
        const panel = document.querySelector('[role="tabpanel"]') as HTMLElement;
        const barCs = getComputedStyle(barEl);
        const linkCs = getComputedStyle(link);
        return {
          barTop: Math.round(barEl.getBoundingClientRect().top),
          barHeight: Math.round(barEl.getBoundingClientRect().height),
          barFlexWrap: barCs.flexWrap,
          tablistTop: Math.round(tablist.getBoundingClientRect().top),
          tablistHeight: Math.round(tablist.getBoundingClientRect().height),
          linkHeight: Math.round(link.getBoundingClientRect().height),
          linkFontSize: parseFloat(linkCs.fontSize),
          linkFontWeight: linkCs.fontWeight,
          linkWhiteSpace: linkCs.whiteSpace,
          panelGap: Math.round(
            panel.getBoundingClientRect().top - barEl.getBoundingClientRect().bottom,
          ),
        };
      });
    };

    const pluginsBar = await measureTabBar('/plugins');
    const fedBar = await measureTabBar('/federation?range=7d');

    expect(Math.abs(pluginsBar.barTop - fedBar.barTop), `T4 barTop @ ${vp.width}`).toBeLessThanOrEqual(1);
    expect(pluginsBar.barHeight, `T2/T4 plugins barHeight @ ${vp.width}`).toBe(vp.tabHeight + 1);
    expect(fedBar.barHeight, `T2/T4 federation barHeight @ ${vp.width}`).toBe(vp.tabHeight + 1);
    expect(pluginsBar.tablistHeight, `T2 plugins tablist @ ${vp.width}`).toBe(vp.tabHeight);
    expect(fedBar.tablistHeight, `T2 federation tablist @ ${vp.width}`).toBe(vp.tabHeight);
    expect(pluginsBar.barFlexWrap, `T2 plugins nowrap @ ${vp.width}`).toBe('nowrap');
    expect(fedBar.barFlexWrap, `T2 federation nowrap @ ${vp.width}`).toBe('nowrap');
    expect(pluginsBar.linkHeight, `L2 plugins linkHeight @ ${vp.width}`).toBe(vp.tabHeight);
    expect(fedBar.linkHeight, `L2 federation linkHeight @ ${vp.width}`).toBe(vp.tabHeight);
    expect(pluginsBar.linkFontSize, `L2 fontSize @ ${vp.width}`).toBe(13);
    expect(fedBar.linkFontSize, `L2 fontSize @ ${vp.width}`).toBe(13);
    expect(pluginsBar.linkWhiteSpace, `L2 nowrap @ ${vp.width}`).toBe('nowrap');
    expect(fedBar.linkWhiteSpace, `L2 nowrap @ ${vp.width}`).toBe('nowrap');
    expect(pluginsBar.panelGap, `T3 plugins gap @ ${vp.width}`).toBe(32);
    expect(fedBar.panelGap, `T3 federation gap @ ${vp.width}`).toBe(32);

    // T5: switching Federation tab to Automated setup must not shift the tab bar.
    const sdk = uiSdkFor(page);
    const federationTabs = { component: 'document-tabs', label: 'Federation sections' };
    await expect.poll(() => sdk.read({ ...federationTabs, state: { value: 'config' } })).toHaveLength(1);
    await page.getByRole('tab', { name: 'Automated setup' }).click();
    await expect.poll(() => sdk.read({ ...federationTabs, state: { value: 'setup' } })).toHaveLength(1);
    const afterSwitchTop = await page
      .locator('[data-slot="page-tabs"] > div')
      .first()
      .evaluate((el) => Math.round(el.getBoundingClientRect().top));
    expect(Math.abs(afterSwitchTop - fedBar.barTop), `T5 tab switch @ ${vp.width}`).toBeLessThanOrEqual(1);
    expect(await sdk.act({ target: federationTabs, action: 'setValue', args: ['config'] })).toEqual({ ok: true });
    await expect(page.getByRole('tab', { name: /^Configuration/ })).toHaveAttribute('aria-selected', 'true');
    const selections = (await sdk.changes()).filter(change =>
      change.component === federationTabs.component && change.key === 'value',
    );
    expect(selections.slice(-2).map(change => change.source)).toEqual(['mouse', 'agent']);
  });
}

test('H3/L1/S1/S2/FR3: plugin detail gap (+32px), router trailing link, federation independent scroll & pinned footer, and 90rem centering', async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installMockAdminApi(page);

  // H3: Plugin detail sub-route header-to-body gap must be +32px (never negative overlap).
  await page.goto('/plugins?plugin=builtin-subscription-preference-fixture', {
    waitUntil: 'domcontentloaded',
  });
  await expect(
    page.getByRole('heading', { name: /subscription-preference/i }),
  ).toBeVisible();
  const detailGap = await page.evaluate(() => {
    const h1 = document.querySelector('#main-content h1') as HTMLElement;
    const headerWrap = h1.closest('div.space-y-1') as HTMLElement;
    const bodyWrap = headerWrap.nextElementSibling as HTMLElement;
    return Math.round(
      bodyWrap.getBoundingClientRect().top - headerWrap.getBoundingClientRect().bottom,
    );
  });
  expect(detailGap, 'H3 plugin detail header-to-body gap').toBe(32);

  // L1: /plugins trailing link navigates via client router (no full reload).
  await page.goto('/plugins', { waitUntil: 'domcontentloaded' });
  await page.evaluate(() => {
    (window as unknown as Record<string, boolean>).__spaMarker = true;
  });
  await page.locator('[data-slot="page-tabs"] a').click();
  await expect(page).toHaveURL(/\/principals/);
  const stayedSpa = await page.evaluate(
    () => (window as unknown as Record<string, boolean>).__spaMarker === true,
  );
  expect(stayedSpa, 'L1 router navigation without full page reload').toBe(true);

  // S1 / S2: Federation Configuration locks viewport height, pins Signing keys footer,
  // and scrolls issuer list and detail pane independently.
  await page.goto('/federation?range=7d', { waitUntil: 'domcontentloaded' });
  await expect(page.getByTestId('federation-split')).toBeVisible();
  await expect(page.getByRole('button', { name: /issuer-14/i })).toBeAttached();
  await expect(page.getByText('mapping-rule-08')).toBeAttached();

  const scrollProof = await page.evaluate(() => {
    const issuerScroll = document.querySelector(
      '[data-testid="federation-issuer-list-scroll"]',
    ) as HTMLElement;
    const detailScroll = document.querySelector(
      '[data-testid="federation-detail-scroll"]',
    ) as HTMLElement;
    const footer = document.querySelector(
      '[data-testid="federation-rail-footer"]',
    ) as HTMLElement;

    const initialFooterBottom = Math.round(footer.getBoundingClientRect().bottom);
    const docScrollHeight = document.documentElement.scrollHeight;

    issuerScroll.scrollTop = 200;
    const issuerTopAfter = issuerScroll.scrollTop;
    const detailTopWhileIssuerScrolled = detailScroll.scrollTop;
    const footerAfterIssuerScroll = Math.round(footer.getBoundingClientRect().bottom);

    detailScroll.scrollTop = 220;
    const detailTopAfter = detailScroll.scrollTop;
    const issuerTopWhileDetailScrolled = issuerScroll.scrollTop;
    const footerAfterDetailScroll = Math.round(footer.getBoundingClientRect().bottom);

    return {
      innerHeight: window.innerHeight,
      docScrollHeight,
      initialFooterBottom,
      issuerTopAfter,
      detailTopWhileIssuerScrolled,
      footerAfterIssuerScroll,
      detailTopAfter,
      issuerTopWhileDetailScrolled,
      footerAfterDetailScroll,
    };
  });

  expect(scrollProof.docScrollHeight, 'S1 no outer document scroll').toBeLessThanOrEqual(
    scrollProof.innerHeight + 1,
  );
  expect(scrollProof.issuerTopAfter, 'S1 issuer list scrolls').toBeGreaterThan(0);
  expect(scrollProof.detailTopWhileIssuerScrolled, 'S1 detail stays independent').toBe(0);
  expect(scrollProof.detailTopAfter, 'S1 detail pane scrolls').toBeGreaterThan(0);
  expect(scrollProof.issuerTopWhileDetailScrolled, 'S1 issuer list stays independent').toBe(
    scrollProof.issuerTopAfter,
  );
  expect(scrollProof.footerAfterIssuerScroll, 'S2 footer pinned on rail scroll').toBe(
    scrollProof.initialFooterBottom,
  );
  expect(scrollProof.footerAfterDetailScroll, 'S2 footer pinned on detail scroll').toBe(
    scrollProof.initialFooterBottom,
  );

  // FR3 wide probe: at 1920px, DocumentFrame caps width at 1440px (90rem) and centers cleanly.
  await page.setViewportSize({ width: 1920, height: 900 });
  const wideRect = await page.evaluate(() => {
    const main = document.querySelector('#main-content') as HTMLElement;
    const frame = main.querySelector('[data-frame="document"]') as HTMLElement;
    const mRect = main.getBoundingClientRect();
    const fRect = frame.getBoundingClientRect();
    return {
      frameWidth: Math.round(fRect.width),
      leftMargin: Math.round(fRect.left - mRect.left),
      rightMargin: Math.round(mRect.right - fRect.right),
    };
  });
  expect(wideRect.frameWidth, 'FR3 90rem max-width cap').toBe(1440);
  expect(Math.abs(wideRect.leftMargin - wideRect.rightMargin), 'FR3 centered').toBeLessThanOrEqual(2);
});

for (const vp of VIEWPORTS) {
  test(`D2/D3/D4/D6: wizard and auto dialogs stay viewport-centered, contained, and coordinate-stable at ${vp.width}x${vp.height}`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: vp.width, height: vp.height });
    await installMockAdminApi(page);

    await page.goto('/upstreams', { waitUntil: 'domcontentloaded' });
    const newBtn = page.getByRole('button', { name: 'Add upstream' }).first();
    await expect(newBtn).toBeVisible({ timeout: 15_000 });
    await newBtn.click();

    const measureWizard = async () => {
      const popup = page.locator('[role="dialog"]').last();
      await expect(popup).toBeVisible();
      return page.evaluate(async () => {
        const dialogs = Array.from(document.querySelectorAll('[role="dialog"]'));
        const dlg = dialogs[dialogs.length - 1] as HTMLElement;
        for (const anim of dlg.getAnimations()) anim.finish();
        const header = dlg.querySelector('[data-slot="dialog-header"]') as HTMLElement;
        const footer = dlg.querySelector('[data-slot="dialog-footer"]') as HTMLElement;
        const stepBody = dlg.querySelector('[data-slot="wizard-step-body"]') as HTMLElement;
        const rail = dlg.querySelector('[data-slot="wizard-rail"]') as HTMLElement | null;
        const closeBtn = dlg.querySelector('[aria-label="Close dialog"]') as HTMLElement;
        const buttons = Array.from(footer.querySelectorAll('button')) as HTMLElement[];
        const primaryBtn = buttons[buttons.length - 1];
        const r = (el: HTMLElement | null) => {
          if (!el) return null;
          const b = el.getBoundingClientRect();
          return { x: b.x, y: b.y, width: b.width, height: b.height, right: b.right, bottom: b.bottom };
        };
        return {
          innerWidth: window.innerWidth,
          innerHeight: window.innerHeight,
          overflowX: dlg.scrollWidth - dlg.clientWidth,
          scrollTop: stepBody.scrollTop,
          scrollHeight: stepBody.scrollHeight,
          clientHeight: stepBody.clientHeight,
          popup: r(dlg),
          header: r(header),
          footer: r(footer),
          closeBtn: r(closeBtn),
          primaryBtn: r(primaryBtn),
          rail: rail ? r(rail) : null,
        };
      });
    };

    const assertWithin1px = (a: number, b: number, label: string) => {
      expect(Math.abs(a - b), `${label} (${a} vs ${b})`).toBeLessThanOrEqual(1);
    };

    const assertContained = (m: Awaited<ReturnType<typeof measureWizard>>, stepLabel: string) => {
      expect(m.popup, `${stepLabel} popup`).not.toBeNull();
      const p = m.popup!;
      expect(p.y, `D2 top>=0 ${stepLabel}`).toBeGreaterThanOrEqual(-1);
      expect(p.bottom, `D2 bottom<=vh ${stepLabel}`).toBeLessThanOrEqual(m.innerHeight + 1);
      expect(p.x, `D2 left>=0 ${stepLabel}`).toBeGreaterThanOrEqual(-1);
      expect(p.right, `D2 right<=vw ${stepLabel}`).toBeLessThanOrEqual(m.innerWidth + 1);
      expect(
        Math.abs(p.x + p.width / 2 - m.innerWidth / 2),
        `D2 horizontally centered ${stepLabel}`,
      ).toBeLessThanOrEqual(2);
      expect(
        Math.abs(p.y + p.height / 2 - m.innerHeight / 2),
        `D2 vertically centered ${stepLabel}`,
      ).toBeLessThanOrEqual(2);
      expect(m.overflowX, `D2 overflowX ${stepLabel}`).toBeLessThanOrEqual(1);
    };

    // Step 0: Provider
    const step0 = await measureWizard();
    assertContained(step0, 'provider');

    // Single-click Anthropic -> Step 1: Kind
    const dlg = page.locator('[role="dialog"]').last();
    await dlg.getByRole('button', { name: /Anthropic/i }).click();
    await expect(dlg.getByRole('heading', { name: 'How to connect' })).toBeVisible();
    const step1 = await measureWizard();
    assertContained(step1, 'kind');
    expect(step1.scrollTop, 'D4 step scrollTop reset on kind').toBe(0);

    // Single-click Workload identity (WIF) -> Step 2: AI-first WIF view, then Manual setup guide
    await dlg.getByRole('button', { name: /Workload identity \(WIF\)/i }).click();
    await expect(dlg.getByRole('heading', { name: 'Connect Anthropic WIF' })).toBeVisible();
    const wifAi = await measureWizard();
    assertContained(wifAi, 'wif-ai');
    expect(wifAi.scrollTop, 'D4 step scrollTop reset on wif-ai').toBe(0);

    await dlg.getByRole('radio', { name: 'Manual', exact: true }).click();
    await expect(dlg.getByRole('heading', { name: 'Register trust in Anthropic' })).toBeVisible();
    await expect(dlg.getByText('Step 1 · Issuer (Custom OIDC · Inline keys)')).toBeVisible();
    const step2 = await measureWizard();
    assertContained(step2, 'wif');
    expect(step2.scrollTop, 'D4 step scrollTop reset on wif').toBe(0);

    for (const [name, s] of [
      ['kind', step1],
      ['wif-ai', wifAi],
      ['wif', step2],
    ] as const) {
      assertWithin1px(s.popup!.x, step0.popup!.x, `D4 popup.x (${name})`);
      assertWithin1px(s.popup!.y, step0.popup!.y, `D4 popup.y (${name})`);
      assertWithin1px(s.popup!.width, step0.popup!.width, `D4 popup.width (${name})`);
      assertWithin1px(s.popup!.height, step0.popup!.height, `D4 popup.height (${name})`);
      assertWithin1px(s.header!.bottom, step0.header!.bottom, `D4 header.bottom (${name})`);
      assertWithin1px(s.closeBtn!.x, step0.closeBtn!.x, `D4 close.x (${name})`);
      assertWithin1px(s.closeBtn!.y, step0.closeBtn!.y, `D4 close.y (${name})`);
      assertWithin1px(s.footer!.y, step0.footer!.y, `D4 footer.y (${name})`);
      assertWithin1px(s.footer!.bottom, step0.footer!.bottom, `D4 footer.bottom (${name})`);
      assertWithin1px(s.primaryBtn!.bottom, step0.primaryBtn!.bottom, `D4 primary.bottom (${name})`);
    }

    // D3: scrolling tall WIF step body keeps header, footer, and desktop StepRail pinned
    await page.evaluate(() => {
      const dialogs = Array.from(document.querySelectorAll('[role="dialog"]'));
      const current = dialogs[dialogs.length - 1] as HTMLElement;
      const body = current.querySelector('[data-slot="wizard-step-body"]') as HTMLElement;
      body.scrollTop = 240;
    });
    const afterScroll = await measureWizard();
    assertWithin1px(afterScroll.header!.y, step2.header!.y, 'D3 header pinned on body scroll');
    assertWithin1px(afterScroll.footer!.y, step2.footer!.y, 'D3 footer pinned on body scroll');
    if (vp.width >= 768) {
      assertWithin1px(afterScroll.rail!.y, step2.rail!.y, 'D3 wizard rail pinned on body scroll');
    }

    // Back from WIF resets scrollTop to 0 and keeps coordinates pinned
    await dlg.getByRole('button', { name: 'Back' }).click();
    await expect(dlg.getByRole('heading', { name: 'How to connect' })).toBeVisible();
    const backToKind = await measureWizard();
    expect(backToKind.scrollTop, 'D4 scrollTop reset after Back').toBe(0);
    assertWithin1px(backToKind.footer!.bottom, step0.footer!.bottom, 'D4 footer pinned after Back');

    // Also verify D2 on auto modal with expandable accordion (/principals New principal)
    await page.goto('/principals', { waitUntil: 'domcontentloaded' });
    const newPrincipalBtn = page.locator('#btn-new-principal');
    await expect(newPrincipalBtn).toBeVisible({ timeout: 15_000 });
    await newPrincipalBtn.click();
    const pDlg = page.locator('[role="dialog"]').last();
    await expect(pDlg).toBeVisible();
    await pDlg.evaluate((el) => {
      for (const anim of el.getAnimations()) anim.finish();
    });
    const limitsToggle = pDlg.getByText(/Default limits/i);
    if (await limitsToggle.isVisible()) {
      await limitsToggle.click();
    }
    const pBox = await pDlg.boundingBox();
    expect(pBox).not.toBeNull();
    expect(pBox!.y, 'D2 auto modal top>=0 after expand').toBeGreaterThanOrEqual(-1);
    expect(pBox!.y + pBox!.height, 'D2 auto modal bottom<=vh after expand').toBeLessThanOrEqual(
      vp.height + 1,
    );
    expect(
      Math.abs(pBox!.y + pBox!.height / 2 - vp.height / 2),
      'D2 auto modal vertically centered after expand',
    ).toBeLessThanOrEqual(2);
  });
}

test('Settings Workload identities handoff and 3-step WIF connect flow work end-to-end at 1440px', async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installMockAdminApi(page);

  await page.goto('/settings', { waitUntil: 'domcontentloaded' });
  await expect(page.getByText('Workload identities')).toBeVisible({ timeout: 15_000 });
  await expect(page.getByText('aws-sts')).toBeVisible();
  await expect(page.getByText('gemini, vertex only')).toBeVisible();

  // Single compatible provider (aws-sts -> gemini) launches directly into the Google WIF wizard.
  await page.getByTestId('wif-add-upstream-aws-sts').click();
  await expect(page).toHaveURL(/\/upstreams/);
  const googleDlg = page.locator('[role="dialog"]').last();
  await expect(
    googleDlg.getByRole('heading', { name: 'Connect Gemini WIF' }),
  ).toBeVisible();
  const sdk = uiSdkFor(page);
  const openWizard = { component: 'dialog', label: 'New upstream', state: { open: true } };
  await expect.poll(() => sdk.read(openWizard)).toHaveLength(1);
  await googleDlg.getByRole('button', { name: 'Cancel' }).click();
  await expect.poll(() => sdk.read(openWizard)).toHaveLength(0);

  // Anthropic WIF Manual 2-step flow with private K8s inline JWKS + Quick-Paste + verify-on-submit.
  await page.getByRole('button', { name: 'Add upstream' }).first().click();
  const dlg = page.locator('[role="dialog"]').last();
  await dlg.getByRole('button', { name: /Anthropic/i }).click();
  await dlg.getByRole('button', { name: /Workload identity \(WIF\)/i }).click();
  await expect(
    dlg.getByRole('heading', { name: 'Connect Anthropic WIF' }),
  ).toBeVisible();
  await dlg.getByRole('radio', { name: 'Manual', exact: true }).click();
  await expect(
    dlg.getByRole('heading', { name: 'Register trust in Anthropic' }),
  ).toBeVisible();
  await expect(dlg.getByText('kubectl get --raw /openid/v1/jwks')).toBeVisible();

  await dlg.getByTestId('wif-wizard-next').click();
  await expect(
    dlg.getByRole('heading', { name: 'Bind Anthropic IDs & save' }),
  ).toBeVisible();

  // Quick-Paste fills all 4 Anthropic IDs at once; submit verifies and creates in one RPC.
  await dlg.getByLabel('Paste Claude Console Step 4 snippet').fill(
    'curl -d \'{"federation_rule_id":"fdrl_01E2E","organization_id":"123e4567-e89b-12d3-a456-426614174000","service_account_id":"svac_01E2E"}\'',
  );
  await expect(dlg.getByTestId('anthropic-snippet-status')).toContainText('Auto-filled');
  await expect(dlg.getByTestId('wif-verify-btn')).toHaveCount(0);
  await expect(dlg.getByTestId('wif-connect-submit')).toBeEnabled();
  await expect.poll(() => sdk.read(openWizard)).toHaveLength(1);
  await dlg.getByTestId('wif-connect-submit').click();
  await expect(dlg).toBeHidden();
  await expect.poll(() => sdk.read(openWizard)).toHaveLength(0);
});
