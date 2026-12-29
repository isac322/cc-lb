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

/** `pad`: the frame's side padding; `top`: the space above the content. */
const VIEWPORTS = [
  { width: 390, height: 844, pad: 16, top: 16 },
  { width: 768, height: 900, pad: 24, top: 24 },
  { width: 1024, height: 900, pad: 28, top: 28 },
  { width: 1440, height: 900, pad: 28, top: 28 },
] as const;

interface RouteScenario {
  routeKey: string;
  url: string;
  /** The heading in the top bar. */
  title: string;
  readySelector: string;
  expectedScrollPolicy: 'page' | 'panes-when-roomy' | 'panes-always';
}

const ROUTE_SCENARIOS: readonly RouteScenario[] = [
  {
    routeKey: '/',
    url: '/',
    title: 'Overview',
    readySelector: '[data-testid="overview"]',
    expectedScrollPolicy: 'page',
  },
  {
    routeKey: '/providers/$provider',
    url: '/providers/anthropic',
    title: 'Anthropic',
    readySelector: '[data-testid="provider-overview"]',
    expectedScrollPolicy: 'page',
  },
  {
    routeKey: '/upstreams',
    url: '/upstreams',
    title: 'Upstreams',
    readySelector: '[data-frame="split"]',
    expectedScrollPolicy: 'panes-always',
  },
  {
    routeKey: '/principals',
    url: '/principals',
    title: 'Principals',
    readySelector: '[data-frame="split"]',
    expectedScrollPolicy: 'panes-always',
  },
  {
    routeKey: '/connect',
    url: '/connect',
    title: 'Connect',
    readySelector: '[data-frame="document"] [role="radiogroup"]',
    expectedScrollPolicy: 'page',
  },
  {
    routeKey: '/federation',
    url: '/federation',
    title: 'Federation',
    readySelector: '[data-frame="split"]',
    expectedScrollPolicy: 'panes-always',
  },
  {
    routeKey: '/logs',
    url: '/logs',
    title: 'Logs',
    readySelector: '[data-frame="console"]',
    expectedScrollPolicy: 'panes-when-roomy',
  },
  {
    routeKey: '/audit',
    url: '/audit',
    title: 'Audit',
    readySelector: '[data-frame="console"]',
    expectedScrollPolicy: 'panes-when-roomy',
  },
  {
    routeKey: '/plugins',
    url: '/plugins',
    title: 'Plugins',
    readySelector: '[data-slot="page-tabs"]',
    expectedScrollPolicy: 'page',
  },
  {
    routeKey: '/access',
    url: '/access',
    title: 'Console access',
    readySelector: '[data-frame="document"]',
    expectedScrollPolicy: 'page',
  },
  {
    routeKey: '/settings',
    url: '/settings',
    title: 'Settings',
    readySelector: '[data-frame="document"]',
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
    if (p === '/admin/v1/connect') {
      return json({
        public_proxy_url: 'https://cc-lb.runbear.io',
        proxy_keys_disabled: false,
        has_principals: true,
        federation_enabled: true,
        default_issuer_id: null,
        issuers,
        rules,
      });
    }
    if (p === '/admin/v1/federation/issuers') return json({ issuers });
    if (p === '/admin/v1/federation/connect') {
      return json({ default_issuer_id: null, hidden_issuer_ids: [], revision: 0 });
    }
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

/** Everything the frame rules talk about, read once from the settled page. */
function measureFrame(page: Page) {
  return page.evaluate(() => {
    const frames = [...document.querySelectorAll<HTMLElement>('#main-content [data-frame]')];
    const frame = frames[0];
    if (!frame) throw new Error('No page frame');
    const headings = [...document.querySelectorAll<HTMLElement>('h1')];
    const heading = headings[0];
    const box = frame.getBoundingClientRect();
    const style = getComputedStyle(frame);
    const first = [...frame.children].find((el) => el.getBoundingClientRect().height > 0);
    return {
      frameCount: frames.length,
      frameKind: frame.dataset.frame,
      scrollPolicy: frame.dataset.scrollPolicy,
      headings: headings.map((el) => el.textContent),
      headingInPage: heading?.closest('#main-content') != null,
      headingBox: heading?.getBoundingClientRect().toJSON() as DOMRect | undefined,
      frameLeft: box.left,
      frameWidth: box.width,
      // The room on both sides of the frame inside the sheet.
      marginLeft: box.left - (frame.parentElement?.getBoundingClientRect().left ?? 0),
      marginRight: (frame.parentElement?.getBoundingClientRect().right ?? 0) - box.right,
      paddingLeft: Number.parseFloat(style.paddingLeft),
      paddingRight: Number.parseFloat(style.paddingRight),
      contentTop: first ? first.getBoundingClientRect().top - box.top : null,
      scrollWidth: document.documentElement.scrollWidth,
      scrollHeight: document.documentElement.scrollHeight,
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
    };
  });
}

async function openScenario(page: Page, scenario: RouteScenario) {
  await page.goto(scenario.url, { waitUntil: 'domcontentloaded' });
  await expect(page.locator(scenario.readySelector).first()).toBeVisible({ timeout: 15_000 });
  await expect(page).toHaveURL((url) => url.pathname === scenario.url);
}

for (const vp of VIEWPORTS) {
  test(`FR1/FR3/FR4/H1/H2/S1/N1: every route satisfies frame geometry at ${vp.width}x${vp.height}`, async ({
    page,
  }) => {
    const declared = loadDeclaredFrames();
    await page.setViewportSize({ width: vp.width, height: vp.height });
    await installMockAdminApi(page);

    for (const scenario of ROUTE_SCENARIOS) {
      await openScenario(page, scenario);
      const at = `${scenario.routeKey} @ ${vp.width}`;
      const kind = declared[scenario.routeKey];
      const m = await measureFrame(page);

      expect(m.frameCount, `FR1 ${at}`).toBe(1);
      expect(m.frameKind, `FR2 ${at}`).toBe(kind);
      expect(m.scrollPolicy, `S1 ${at}`).toBe(scenario.expectedScrollPolicy);

      // One heading, in the shell and not in the page, on the content's edge.
      expect(m.headings, `H1 ${at}`).toEqual([scenario.title]);
      expect(m.headingInPage, `H1 in the shell ${at}`).toBe(false);
      await expect(page.locator('h1'), `H1 visible ${at}`).toBeInViewport({ ratio: 1 });
      expect(
        Math.abs((m.headingBox?.left ?? 0) - (m.frameLeft + vp.pad)),
        `H1 on the frame's left edge ${at}`,
      ).toBeLessThanOrEqual(1);

      expect(m.scrollWidth, `N1 overflow ${at}`).toBeLessThanOrEqual(m.innerWidth + 1);

      if (kind === 'split') {
        // The panes bring their own padding.
        expect(m.contentTop, `FR4 ${at}`).toBe(0);
      } else {
        expect(m.paddingLeft, `FR3 ${at}`).toBe(vp.pad);
        expect(m.paddingRight, `FR3 ${at}`).toBe(vp.pad);
        // H2: a page without a description has nothing above its content.
        expect(Math.abs((m.contentTop ?? 0) - vp.top), `FR4/H2 ${at}`).toBeLessThanOrEqual(1);
      }

      const panes =
        scenario.expectedScrollPolicy === 'panes-always' ||
        (scenario.expectedScrollPolicy === 'panes-when-roomy');
      if (panes) {
        expect(m.scrollHeight, `S1 no outer scroll ${at}`).toBeLessThanOrEqual(m.innerHeight + 1);
      }
    }
  });
}

/** Requests enough for two pages, so the paging bar stands below the rows. */
async function installRequestRows(page: Page) {
  await installMockAdminApi(page);
  const newest = 1_800_000_000_000;
  const events = Array.from({ length: 50 }, (_, index) => ({
    event_id: `event-${index}`,
    request_id: `request-${index}`,
    event_kind: 'messages',
    model: 'claude-sonnet-5-5',
    ts: Math.floor(newest / 1000) - index,
    ts_ms: newest - index * 1000,
    status: 200,
    error_code: null,
    duration_ms: 1200,
    input_tokens: 1000,
    output_tokens: 100,
  }));
  await page.route('**/admin/v1/events/recent**', (route) =>
    route.fulfill({
      json: { events, observed: true, count: events.length, limit: 50 },
    }),
  );
  await page.route('**/admin/v1/audit?**', (route) =>
    route.fulfill({
      json: {
        entries: events.map((event) => ({
          request_id: event.request_id,
          ts: event.ts,
          status: 200,
          category: 'write',
          actor: 'ops',
          admin_action: 'config_draft_put',
        })),
        next_cursor: null,
      },
    }),
  );
}

const consoleScroll = (page: Page) =>
  page.evaluate(() => {
    const frame = document.querySelector<HTMLElement>('[data-frame="console"]')!;
    const pane = frame.querySelector<HTMLElement>('[data-console-pane]')!;
    const scrolling = document.scrollingElement!;
    const bar = document.querySelector('.shell-tabs')?.getBoundingClientRect();
    const clear =
      bar && bar.top > innerHeight / 2 ? bar.top : innerHeight;
    return {
      pageRoom: scrolling.scrollHeight - scrolling.clientHeight,
      paneRoom:
        getComputedStyle(pane).overflowY === 'auto'
          ? pane.scrollHeight - pane.clientHeight
          : 0,
      paneHeight: pane.clientHeight,
      sideways: scrolling.scrollWidth - scrolling.clientWidth,
      end: Math.round(frame.getBoundingClientRect().bottom - clear),
      rem: Number.parseFloat(getComputedStyle(document.documentElement).fontSize),
    };
  });

/**
 * Rows are loaded, and the layout and scroll position stood still for three
 * frames: a new size, then the rows' answer to it, each take one.
 */
const consoleSettled = (page: Page) =>
  page.waitForFunction(
    ({ width, height }) =>
      new Promise<boolean>((resolve) => {
        let last = '';
        let still = 0;
        const look = () => {
          const pane = document.querySelector('[data-console-pane]');
          if (!pane || document.querySelector('[data-frame="console"] [aria-busy="true"]')) {
            resolve(false);
            return;
          }
          const box = pane.getBoundingClientRect();
          const root = document.scrollingElement!;
          const now = [
            innerWidth === width && innerHeight === height,
            root.scrollHeight, root.scrollTop, pane.scrollHeight, pane.scrollTop,
            box.top, box.width, box.height,
          ].join();
          still = now === last && now.startsWith('true') ? still + 1 : 0;
          last = now;
          if (still === 3) resolve(true);
          else requestAnimationFrame(look);
        };
        look();
      }),
    page.viewportSize()!,
  );

const CONSOLE_SCREENS: readonly [number, number, 'rows' | 'page'][] = [
  [1920, 1080, 'rows'],
  [1440, 900, 'rows'],
  [1440, 600, 'rows'],
  [1280, 720, 'rows'],
  [1024, 768, 'rows'],
  [768, 1024, 'rows'],
  [390, 844, 'rows'],
  [390, 664, 'page'],
  [844, 390, 'page'],
  // Below 500px the bars scroll away with the page, however little it holds.
  [1920, 490, 'page'],
  [1440, 480, 'page'],
  [932, 430, 'page'],
];

test('S1: Logs and Audit scroll the rows, or on a low screen the page, never both', async ({
  page,
}) => {
  test.slow();
  await installRequestRows(page);
  const chips =
    '&status=2xx&harness=claude_code&model=claude&event_kind=messages&session=thread-with-a-long-id-1234567890';
  for (const url of ['/logs?range=7d', `/logs?range=7d${chips}`, '/audit']) {
    for (const scale of [1, 2]) {
      await page.goto(url);
      await expect(page.locator('[data-console-pane]')).toBeVisible();
      await page.evaluate((factor) => {
        document.documentElement.style.fontSize = `${factor * 100}%`;
      }, scale);
      for (const [width, height, scrolls] of CONSOLE_SCREENS) {
        await page.setViewportSize({ width, height });
        const at = `${url} @ ${width}x${height}, text ${scale * 100}%`;
        await consoleSettled(page);
        const now = await consoleScroll(page);
        expect(Math.min(now.pageRoom, now.paneRoom), `S1 one thing scrolls ${at}`).toBeLessThanOrEqual(1);
        expect(now.sideways, `N1 ${at}`).toBeLessThanOrEqual(1);
        if (now.pageRoom <= 1) {
          expect(now.end, `S1 inside the sheet ${at}`).toBeLessThanOrEqual(1);
        }
        if (now.paneRoom > 0) {
          // About five rows, or the page would scroll.
          expect(now.paneHeight, `S1 room for rows ${at}`).toBeGreaterThanOrEqual(
            Math.floor(15 * now.rem),
          );
        }
        if (url === '/logs?range=7d' && scale === 1) {
          expect(now.paneRoom > 0 ? 'rows' : 'page', at).toBe(scrolls);
        }
        // The end of the page stands clear of the phone bar.
        await page.evaluate(() => scrollTo(0, document.body.scrollHeight));
        await consoleSettled(page);
        expect((await consoleScroll(page)).end, `S1 end ${at}`).toBeLessThanOrEqual(1);
        await page.evaluate(() => scrollTo(0, 0));
        await consoleSettled(page);
      }
    }
  }
});

test('S1: the switch between rows and page happens once and keeps the reading place', async ({
  page,
}) => {
  await installRequestRows(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/logs?range=7d');
  await expect(page.locator('[data-request-id]')).toHaveCount(50);
  await page.waitForLoadState('networkidle');
  await page.evaluate(() => {
    const frame = document.querySelector('[data-frame="console"]')!;
    const flips = { count: 0 };
    Object.assign(window, { flips });
    new MutationObserver((changes) => {
      flips.count += changes.length;
    }).observe(frame, { attributeFilter: ['data-panes'] });
    document.querySelector('[data-console-pane]')!.scrollTop = 900;
  });
  const firstShown = () =>
    page.evaluate(() => {
      const pane = document.querySelector('[data-console-pane]')!;
      const top = Math.max(
        pane.getBoundingClientRect().top,
        document.querySelector('h1')!.closest('header')?.getBoundingClientRect()
          .bottom ?? 0,
      );
      return [...pane.querySelectorAll('[data-request-id]')].findIndex(
        (row) => row.getBoundingClientRect().bottom > top + 32,
      );
    });
  const before = await firstShown();
  expect(before).toBeGreaterThan(10);
  for (let height = 900; height >= 520; height -= 20) {
    await page.setViewportSize({ width: 1440, height });
    await page.evaluate(() => new Promise(requestAnimationFrame));
  }
  await expect.poll(async () => (await consoleScroll(page)).pageRoom).toBeGreaterThan(0);
  expect(await page.evaluate(() => (window as unknown as { flips: { count: number } }).flips.count)).toBe(1);
  expect(Math.abs((await firstShown()) - before)).toBeLessThanOrEqual(1);
  await page.setViewportSize({ width: 1440, height: 900 });
  await expect.poll(async () => (await consoleScroll(page)).pageRoom).toBe(0);
  expect(Math.abs((await firstShown()) - before)).toBeLessThanOrEqual(1);

  // Another width gives the rows another height, up to cards on a phone.
  for (const width of [1000, 760, 390, 760, 1440]) {
    await page.setViewportSize({ width, height: 900 });
    await expect
      .poll(async () => Math.abs((await firstShown()) - before), { message: `${width}px` })
      .toBeLessThanOrEqual(1);
  }

  // A scroll right after that, by find in page or a screen reader, holds too.
  await consoleSettled(page);
  await page.evaluate(() => {
    document.querySelector('[data-console-pane]')!.scrollTop = 0;
  });
  await consoleSettled(page);
  await page.setViewportSize({ width: 1000, height: 900 });
  await consoleSettled(page);
  expect(await firstShown()).toBe(0);
});

test('FR3/H1: on a wide window pages share one left edge, with 1440px of content or 860px for a single task', async ({
  page,
}) => {
  await page.setViewportSize({ width: 2200, height: 1000 });
  await installMockAdminApi(page);

  const lefts = new Map<string, number>();
  for (const scenario of ROUTE_SCENARIOS) {
    await openScenario(page, scenario);
    const m = await measureFrame(page);
    expect(
      Math.abs((m.headingBox?.left ?? 0) - (m.frameLeft + 28)),
      `H1 on the frame's left edge ${scenario.routeKey}`,
    ).toBeLessThanOrEqual(1);
    // Every frame is centred alike; a narrow page only shortens its content.
    expect(m.frameWidth, `FR3 frame ${scenario.routeKey}`).toBe(1440 + 2 * 28);
    const document = page.locator('[data-frame="document"]');
    if (await document.count()) {
      const narrow = scenario.routeKey === '/connect';
      await expect(document, `FR3 ${scenario.routeKey}`).toHaveAttribute('data-width', narrow ? 'narrow' : 'wide');
      const content = await document.locator(':scope > :last-child').boundingBox();
      expect(content?.width, `FR3 content ${scenario.routeKey}`).toBe(narrow ? 860 : 1440);
      expect(Math.round(content?.x ?? 0), `FR3 content edge ${scenario.routeKey}`).toBe(Math.round(m.frameLeft + 28));
    }
    expect(
      Math.abs(m.marginLeft - m.marginRight),
      `FR3 centred ${scenario.routeKey}`,
    ).toBeLessThanOrEqual(1);
    lefts.set(scenario.routeKey, Math.round(m.frameLeft));
  }
  expect(new Set(lefts.values()).size, `FR3 one left edge ${JSON.stringify([...lefts])}`).toBe(1);
});

for (const vp of VIEWPORTS) {
  test(`T1-T5/L1-L2: page tabs fit, stay put and share their row at ${vp.width}x${vp.height}`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: vp.width, height: vp.height });
    await installMockAdminApi(page);
    await page.goto('/plugins', { waitUntil: 'domcontentloaded' });

    const slot = page.locator('[data-slot="page-tabs"]');
    await expect(slot).toBeVisible({ timeout: 15_000 });
    const tabs = slot.getByRole('tab');
    const measure = async () => ({
      list: await slot.getByRole('tablist').boundingBox(),
      slot: await slot.boundingBox(),
      panel: await page.getByRole('tabpanel').boundingBox(),
      tabs: await tabs.evaluateAll((els) => els.map((el) => el.getBoundingClientRect().toJSON() as DOMRect)),
    });

    const before = await measure();
    for (const tab of before.tabs) {
      expect(tab.left, `T2 tab inside @ ${vp.width}`).toBeGreaterThanOrEqual(0);
      expect(tab.right, `T2 tab inside @ ${vp.width}`).toBeLessThanOrEqual(vp.width);
      expect(tab.height, `T2 touch target @ ${vp.width}`).toBeGreaterThanOrEqual(vp.width < 1024 ? 44 : 32);
    }
    expect(
      Math.round((before.panel?.y ?? 0) - ((before.slot?.y ?? 0) + (before.slot?.height ?? 0))),
      `T3 bar to panel @ ${vp.width}`,
    ).toBe(20);

    const sdk = uiSdkFor(page);
    const views = { component: 'document-tabs', label: 'Plugin views' };
    await tabs.filter({ hasText: 'Defaults for new principals' }).click();
    await expect(page).toHaveURL(/tab=defaults/);
    await expect.poll(() => sdk.read({ ...views, state: { value: 'defaults' } })).toHaveLength(1);
    const after = await measure();
    expect(Math.abs((after.list?.y ?? 0) - (before.list?.y ?? 0)), `T5 tab switch @ ${vp.width}`).toBeLessThanOrEqual(1);
    expect(after.tabs.map((tab) => tab.width), `T5 tab widths @ ${vp.width}`).toEqual(before.tabs.map((tab) => tab.width));

    const link = slot.getByRole('link', { name: 'Principals' });
    expect((await link.boundingBox())?.height, `L2 link as tall as a tab @ ${vp.width}`).toBe(vp.width < 1024 ? 44 : 32);
    // L1: the router handles the link, so the page is not loaded again.
    await page.evaluate(() => {
      (window as unknown as Record<string, boolean>).__spaMarker = true;
    });
    await link.click();
    await expect(page).toHaveURL(/\/principals/);
    expect(
      await page.evaluate(() => (window as unknown as Record<string, boolean>).__spaMarker === true),
      'L1 router navigation without full page reload',
    ).toBe(true);
  });
}

test('S1/S2: list and detail scroll on their own and the page never does', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 500 });
  await installMockAdminApi(page);
  await page.goto('/principals', { waitUntil: 'domcontentloaded' });
  const row = page.getByRole('link', { name: /^principal-14/ });
  await expect(row).toBeAttached({ timeout: 15_000 });
  await expect(page.locator('[data-detail-pane]')).toBeVisible();

  const heading = await page.locator('h1').boundingBox();
  await row.scrollIntoViewIfNeeded();
  await expect(row).toBeInViewport({ ratio: 1 });
  const detail = page.locator('[data-detail-pane]');
  expect(await detail.evaluate((el) => el.scrollTop), 'S1 detail stays').toBe(0);

  await detail.evaluate((el) => el.scrollTo(0, 200));
  await expect(row, 'S1 list stays').toBeInViewport({ ratio: 1 });
  expect(await page.evaluate(() => window.scrollY), 'S1 page stays').toBe(0);
  expect(await page.locator('h1').boundingBox(), 'S2 title pinned').toEqual(heading);
});

/** A dialog with its fixed parts and scrolling body, once its entry has ended. */
async function measureDialog(page: Page) {
  // Until its entry starts it stands small, with no animation to finish.
  await expect(page.getByRole('dialog')).not.toHaveAttribute('data-starting-style');
  return page.getByRole('dialog').evaluate((dialog) => {
    for (const animation of dialog.getAnimations()) animation.finish();
    const box = (selector: string) => {
      const el = dialog.querySelector(selector);
      if (!el) throw new Error(`Dialog has no ${selector}`);
      return el.getBoundingClientRect().toJSON() as DOMRect;
    };
    const body = dialog.querySelector('[data-slot="dialog-body"]') as HTMLElement;
    return {
      dialog: dialog.getBoundingClientRect().toJSON() as DOMRect,
      header: box('[data-slot="dialog-header"]'),
      footer: box('[data-slot="dialog-footer"]'),
      close: box('[aria-label="Close dialog"]'),
      scrollTop: body.scrollTop,
      scrollRoom: body.scrollHeight - body.clientHeight,
      overflowX: Math.max(dialog.scrollWidth - dialog.clientWidth, body.scrollWidth - body.clientWidth),
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
    };
  });
}

for (const vp of VIEWPORTS) {
  test(`D2/D3/D4/D6: dialogs stay centred and contained, and only their body scrolls at ${vp.width}x${vp.height}`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: vp.width, height: vp.height });
    await installMockAdminApi(page);

    const expectContained = async (step: string) => {
      const m = await measureDialog(page);
      const at = `${step} @ ${vp.width}`;
      expect(m.dialog.top, `D2 top ${at}`).toBeGreaterThanOrEqual(0);
      expect(m.dialog.bottom, `D2 bottom ${at}`).toBeLessThanOrEqual(m.innerHeight);
      expect(m.dialog.left, `D2 left ${at}`).toBeGreaterThanOrEqual(0);
      expect(m.dialog.right, `D2 right ${at}`).toBeLessThanOrEqual(m.innerWidth);
      expect(Math.abs(m.dialog.left + m.dialog.right - m.innerWidth), `D2 centred across ${at}`).toBeLessThanOrEqual(2);
      expect(Math.abs(m.dialog.top + m.dialog.bottom - m.innerHeight), `D2 centred down ${at}`).toBeLessThanOrEqual(2);
      expect(m.overflowX, `D2 overflow ${at}`).toBeLessThanOrEqual(1);
      expect(m.scrollTop, `D4 step starts at its top ${at}`).toBe(0);
      expect(m.close.height, `D6 close target ${at}`).toBeGreaterThanOrEqual(vp.width < 1024 ? 44 : 32);
      return m;
    };

    await page.goto('/upstreams', { waitUntil: 'domcontentloaded' });
    await page.getByRole('button', { name: 'Add upstream' }).first().click({ timeout: 15_000 });
    const wizard = page.getByRole('dialog', { name: 'Add upstream' });
    await expect(wizard).toBeVisible();
    await expectContained('provider');
    await wizard.getByRole('button', { name: /^Anthropic/ }).click();
    await expect(wizard.getByRole('heading', { name: 'Sign in to Anthropic' })).toBeVisible();
    await expectContained('method');
    await wizard.getByRole('button', { name: /^API key/ }).click();
    await expect(wizard.getByRole('heading', { name: 'Sign in to Anthropic' })).toBeHidden();

    // A short window leaves the step more than it can show.
    await page.setViewportSize({ width: vp.width, height: 420 });
    const step = await expectContained('credential');
    expect(step.scrollRoom, 'D3 the step is taller than the window').toBeGreaterThan(0);
    await wizard.locator('[data-slot="dialog-body"]').evaluate((el) => el.scrollTo(0, el.scrollHeight));
    const scrolled = await measureDialog(page);
    expect(scrolled.scrollTop, 'D3 body scrolls').toBeGreaterThan(0);
    expect(scrolled.header, 'D3 header pinned').toEqual(step.header);
    expect(scrolled.footer, 'D3 footer pinned').toEqual(step.footer);
    await wizard.getByRole('button', { name: 'Back' }).click();
    await expect(wizard.getByRole('heading', { name: 'Sign in to Anthropic' })).toBeVisible();
    await expectContained('back to method');

    await page.setViewportSize({ width: vp.width, height: vp.height });
    await page.goto('/principals', { waitUntil: 'domcontentloaded' });
    await page.locator('#btn-new-principal').click({ timeout: 15_000 });
    await expect(page.getByRole('dialog', { name: 'Add principal' })).toBeVisible();
    await expectContained('add principal');
  });
}

for (const width of [390, 1440]) {
  test(`D2: a long unbroken name wraps inside its dialogs at ${width}px`, async ({ page }) => {
    const name = 'release.engineering.automation.account@subsidiary.example.com-x';
    await page.setViewportSize({ width, height: 844 });
    await installMockAdminApi(page);
    await page.route('**/admin/v1/principals', (route) =>
      route.fulfill({
        json: {
          principals: [
            {
              id: 'p-long',
              name,
              kind: 'machine',
              enabled: true,
              revision: 1,
              allowed_models: [],
              allowed_upstreams: [],
              default_limits: [],
              cache_keepalive: null,
            },
          ],
        },
      }),
    );
    /** The title and controls that reach past the dialog's edge. */
    const cutOff = async (role: 'dialog' | 'alertdialog') => {
      const dialog = page.getByRole(role);
      await expect(dialog).toContainText(name);
      await expect(dialog).not.toHaveAttribute('data-starting-style');
      return dialog.evaluate((el) => {
        for (const animation of el.getAnimations()) animation.finish();
        const edge = el.getBoundingClientRect();
        return [...el.querySelectorAll('h2, input, button')]
          .filter((part) => {
            const range = document.createRange();
            range.selectNodeContents(part);
            return [part.getBoundingClientRect(), range.getBoundingClientRect()].some(
              (box) => box.width > 0 && (box.left < edge.left || box.right > edge.right),
            );
          })
          .map((part) => part.getAttribute('aria-label') ?? part.textContent);
      });
    };

    await page.goto('/principals?selectedId=p-long&view=keys', { waitUntil: 'domcontentloaded' });
    await page.getByRole('button', { name: 'Issue key' }).first().click({ timeout: 15_000 });
    expect(await cutOff('dialog'), 'issue a key').toEqual([]);
    await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click();

    await page.getByRole('button', { name: /^More actions/ }).first().click();
    await page.getByRole('menuitem', { name: 'Delete' }).click();
    expect(await cutOff('alertdialog'), 'delete').toEqual([]);
  });
}

test('Settings Workload identities handoff and 3-step WIF connect flow work end-to-end at 1440px', async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installMockAdminApi(page);

  await page.goto('/settings#workload-identities', { waitUntil: 'domcontentloaded' });
  await expect(page.getByRole('heading', { name: 'Workload identities' })).toBeVisible({ timeout: 15_000 });
  await expect(page.getByText('aws-sts', { exact: true })).toBeVisible();
  await expect(page.getByText(/^Works with Gemini, Vertex/)).toBeVisible();

  // Single compatible provider (aws-sts -> gemini) launches directly into the Google WIF wizard.
  await page.getByTestId('wif-add-upstream-aws-sts').click();
  await expect(page).toHaveURL(/\/upstreams/);
  const wifDialog = page.getByRole('dialog', { name: 'Add upstream with workload identity' });
  await expect(wifDialog.getByRole('heading', { name: 'Set up workload identity for Vertex AI' })).toBeVisible();
  await expect(wifDialog.getByRole('combobox', { name: 'Workload identity' })).toContainText('aws-sts');
  const sdk = uiSdkFor(page);
  const openDialogs = { component: 'dialog', state: { open: true } };
  await expect.poll(() => sdk.read(openDialogs)).toHaveLength(1);
  await wifDialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(wifDialog).toBeHidden();
  await expect.poll(() => sdk.read(openDialogs)).toHaveLength(0);

  // Anthropic by hand with a private K8s issuer: inline JWKS, quick paste, verify on submit.
  await page.getByRole('button', { name: 'Add upstream' }).first().click();
  const dlg = page.getByRole('dialog', { name: 'Add upstream' });
  await dlg.getByRole('button', { name: /^Anthropic/ }).click();
  await dlg.getByRole('button', { name: /^Workload identity/ }).click();
  await dlg.getByRole('radio', { name: 'By hand' }).click();
  await expect(dlg.getByText('kubectl get --raw /openid/v1/jwks')).toBeVisible();

  // One paste fills all Anthropic IDs; submitting verifies and creates in one request.
  await dlg.getByLabel(/^Paste/).fill(
    'curl -d \'{"federation_rule_id":"fdrl_01E2E","organization_id":"123e4567-e89b-12d3-a456-426614174000","service_account_id":"svac_01E2E"}\'',
  );
  await expect(dlg.getByTestId('wif-connect-submit')).toBeEnabled();
  const created = page.waitForRequest(
    (request) => request.method() === 'POST' && new URL(request.url()).pathname === '/admin/v1/upstreams',
  );
  await dlg.getByTestId('wif-connect-submit').click();
  const body = JSON.stringify((await created).postDataJSON());
  for (const id of ['fdrl_01E2E', '123e4567-e89b-12d3-a456-426614174000', 'svac_01E2E']) {
    expect(body, 'pasted ID is sent').toContain(id);
  }
  await expect(dlg).toBeHidden();
  await expect.poll(() => sdk.read(openDialogs)).toHaveLength(0);
});
