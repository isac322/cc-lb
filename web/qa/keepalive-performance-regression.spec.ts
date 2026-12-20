import {
  expect,
  type BrowserContext,
  type Page,
  type Response,
  test,
} from '@playwright/test';
import { spawnSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import {
  appendFileSync,
  mkdirSync,
  openSync,
  readFileSync,
  statSync,
  writeFileSync,
  closeSync,
} from 'node:fs';
import path from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';
import * as z from 'zod';
import { uiSdkFor } from './ui-sdk-browser';

const PHASE = requiredChoice('KEEPALIVE_PHASE', [
  'baseline',
  'candidate',
] as const);
const ENGINE = requiredChoice('KEEPALIVE_ENGINE', [
  'sqlite',
  'postgres',
] as const);
const BACKEND_URL = loopbackOrigin(requiredEnv('KEEPALIVE_BACKEND_URL'));
const WEB_URL = loopbackOrigin(
  process.env.KEEPALIVE_WEB_URL ?? 'http://127.0.0.1:5174',
);
const QA_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(QA_DIR, '../..');
const SCRATCH_DIR =
  process.env.KEEPALIVE_SCRATCH_DIR ??
  path.join(REPO_ROOT, 'target', 'keepalive-qa');
const MANIFEST_PATH =
  process.env.KEEPALIVE_MANIFEST ??
  path.join(SCRATCH_DIR, 'fixture-manifest.json');
const EVIDENCE_DIR =
  process.env.KEEPALIVE_EVIDENCE_DIR ?? path.join(SCRATCH_DIR, 'evidence');
const RUNNER =
  process.env.KEEPALIVE_RUNNER ?? path.join(QA_DIR, 'keepalive-qa-runner.py');
const PYTHON = process.env.KEEPALIVE_PYTHON ?? 'python3';
const TOKEN_FILE = process.env.KEEPALIVE_ADMIN_TOKEN_FILE;
const UI_VISIBILITY_MS = Number(
  process.env.KEEPALIVE_UI_VISIBILITY_MS ?? 30_000,
);
const PERF_HIDDEN_MS = Number(process.env.KEEPALIVE_PERF_HIDDEN_MS ?? 600_000);
const POLL_MS = 5_000;
const POLL_TIMEOUT_MS = 3 * POLL_MS;
if (!Number.isFinite(UI_VISIBILITY_MS) || UI_VISIBILITY_MS < 30_000) {
  throw new Error('KEEPALIVE_UI_VISIBILITY_MS must be at least 30000');
}
if (!Number.isFinite(PERF_HIDDEN_MS) || PERF_HIDDEN_MS < 600_000) {
  throw new Error('KEEPALIVE_PERF_HIDDEN_MS must be at least 600000');
}
const CURSOR_HORIZONS = ['24h', '7d', 'all'] as const;
const CURSOR_ORIGINAL_FIELDS = [
  'entry_id',
  'filter',
  'horizon_start_ms',
  'last_message_at_ms',
  'principal_id',
] as const;
const HORIZON_DURATION_MS = {
  '24h': 24 * 60 * 60 * 1_000,
  '7d': 7 * 24 * 60 * 60 * 1_000,
} as const;
type CursorHorizon = (typeof CURSOR_HORIZONS)[number];

const CursorPayloadSchema = z.object({
  horizon: z.enum(CURSOR_HORIZONS).optional(),
  principal_id: z.string(),
  horizon_start_ms: z.number().nullable(),
  filter: z.enum([
    'all',
    'visible',
    'renewed',
    'scheduled',
    'capped',
    'expired',
    'not_tracked',
    'error',
  ]),
  last_message_at_ms: z.number(),
  entry_id: z.string(),
});

const FixtureManifestSchema = z.object({
  fixture_version: z.literal(3),
  principals: z.object({
    empty: z.string(),
    low: z.string(),
    high_ui: z.string(),
    disabled: z.string(),
    d100k: z.string(),
    st_scale: z.string(),
  }),
  principal_names: z.record(z.string(), z.string()),
  low_ids: z.object({
    active: z.string(),
    scheduled: z.string(),
    terminal: z.string(),
    expired: z.string(),
    decision: z.string(),
    collision: z.string(),
    transition_decision: z.string(),
    transition_session: z.string(),
    cleanup: z.string(),
  }),
  datasets: z.record(
    z.string(),
    z.object({
      engine: z.enum(['sqlite', 'postgres']),
      phase: z.enum(['baseline', 'candidate']),
      server_url: z.string().nullable(),
      anchor_ms: z.number(),
      clock: z.object({
        mode: z.literal('live_utc_requests'),
        fixture_anchor_ms: z.number(),
        request_log_anchor: z.literal('started_at_utc'),
      }),
      lifecycle: z.object({
        expires_at_s: z.number(),
        active_enqueue_state: z.literal('enqueued'),
        run_at: z.literal('future'),
        updated_at_s: z.number(),
      }),
      runtime_profile: z.string(),
      fixture_sha256: z.string(),
      fixture_counts: z.record(z.string(), z.number()),
      expected_list_counts: z.object({
        high_ui: z.object({
          '24h': z.number(),
          '7d': z.number(),
          all: z.number(),
        }),
        d100k: z.object({ '24h': z.number() }),
      }),
    }),
  ),
});
type FixtureManifest = z.infer<typeof FixtureManifestSchema>;

const KeepaliveSummaryBodySchema = z.object({
  renewing_now: z.number(),
  sessions_last_5m: z.number(),
  retained_successful_hits: z.number(),
  cost_saved: z.number().nullable(),
});
const KeepaliveListBodySchema = z
  .object({
    summary: KeepaliveSummaryBodySchema.nullable(),
    groups: z
      .array(
        z
          .object({
            key: z.string(),
            label: z.string(),
            kind: z.enum(['tool', 'state']),
            sessions: z.number(),
            net_pnl: z.number().nullable(),
            total_spent: z.number(),
            total_avoided: z.number().nullable(),
          })
          .passthrough(),
      )
      .nullable(),
    rows: z
      .array(
        z
          .object({
            id: z.string(),
            state: z.string(),
            error: z.string().nullable(),
            attempts: z.number().nullable(),
            retained_renewals: z.number().optional(),
            net_pnl: z.number().nullable(),
            group_key: z.string(),
            group_label: z.string(),
            group_kind: z.enum(['tool', 'state']),
          })
          .passthrough(),
      ),
    next_cursor: z.string().nullable(),
  })
  .passthrough();
const PrincipalDetailBodySchema = z.object({
  id: z.string(),
  revision: z.number(),
  cache_keepalive: z.object({ enabled: z.boolean() }).passthrough(),
});
const DetailTransitionBodySchema = z
  .object({ generation: z.number(), attempts: z.number().nullable() })
  .passthrough();

interface JsonObject {
  [key: string]: unknown;
}

const manifest = FixtureManifestSchema.parse(
  JSON.parse(readFileSync(MANIFEST_PATH, 'utf8')),
);
const dataset = manifest.datasets[`${ENGINE}:${PHASE}`];
if (!dataset) throw new Error(`manifest has no ${ENGINE}:${PHASE} dataset`);
if (dataset.server_url && loopbackOrigin(dataset.server_url) !== BACKEND_URL) {
  throw new Error('KEEPALIVE_BACKEND_URL does not match the prepared manifest');
}
if (dataset.clock.fixture_anchor_ms !== dataset.anchor_ms) {
  throw new Error(
    'manifest fixture anchor differs from clock.fixture_anchor_ms',
  );
}
const fixtureAnchorSeconds = Math.floor(dataset.anchor_ms / 1000);
if (dataset.lifecycle.updated_at_s !== fixtureAnchorSeconds) {
  throw new Error(
    'manifest lifecycle.updated_at_s must equal the fixture anchor',
  );
}
if (
  dataset.lifecycle.expires_at_s !==
  fixtureAnchorSeconds + 7 * 24 * 60 * 60
) {
  throw new Error(
    'manifest lifecycle.expires_at_s must be exactly seven days after the fixture anchor',
  );
}
mkdirSync(EVIDENCE_DIR, { recursive: true });
const RAW_JSONL = path.join(EVIDENCE_DIR, `browser-${ENGINE}-${PHASE}.jsonl`);
const MUTATION_JSONL = path.join(
  EVIDENCE_DIR,
  `mutations-${ENGINE}-${PHASE}.jsonl`,
);

function requiredEnv(name: string): string {
  const value = process.env[name]?.trim();
  if (!value) throw new Error(`${name} is required`);
  return value;
}

function requiredChoice<const T extends readonly string[]>(
  name: string,
  values: T,
): T[number] {
  const value = requiredEnv(name);
  const choices: readonly string[] = values;
  if (!choices.includes(value))
    throw new Error(`${name} must be one of ${values.join(', ')}`);
  return value as T[number];
}

function loopbackOrigin(raw: string): string {
  const parsed = new URL(raw);
  if (!['127.0.0.1', 'localhost', '::1'].includes(parsed.hostname)) {
    throw new Error(`non-loopback origin rejected: ${parsed.hostname}`);
  }
  if (
    parsed.username ||
    parsed.password ||
    parsed.pathname !== '/' ||
    parsed.search ||
    parsed.hash
  ) {
    throw new Error('server URL must be a credential-free origin');
  }
  return parsed.origin;
}

function adminToken(): string | null {
  if (!TOKEN_FILE) return null;
  const mode = statSync(TOKEN_FILE).mode & 0o777;
  if ((mode & 0o077) !== 0)
    throw new Error('KEEPALIVE_ADMIN_TOKEN_FILE must be mode 0600');
  return readFileSync(TOKEN_FILE, 'utf8').trim() || null;
}
function sanitizeTrace(tracePath: string): void {
  if (!TOKEN_FILE) return;
  const completed = spawnSync(
    PYTHON,
    [
      RUNNER,
      'evidence',
      '--manifest',
      MANIFEST_PATH,
      '--engine',
      ENGINE,
      '--phase',
      PHASE,
      '--sanitize-trace',
      tracePath,
      '--token-file',
      TOKEN_FILE,
    ],
    { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] },
  );
  if (completed.status !== 0) {
    throw new Error(`trace redaction failed: ${completed.stderr.trim()}`);
  }
}

function canonical(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(canonical).join(',')}]`;
  if (value !== null && typeof value === 'object') {
    return `{${Object.entries(value)
      .sort(([left], [right]) => left.localeCompare(right))
      .map(([key, item]) => `${JSON.stringify(key)}:${canonical(item)}`)
      .join(',')}}`;
  }
  const encoded = JSON.stringify(value);
  return encoded ?? 'null';
}

function sha256(value: string | Buffer): string {
  return createHash('sha256').update(value).digest('hex');
}

function sha256Json(value: unknown): string {
  return sha256(canonical(value));
}

function sha256Nullable(value: string | null | undefined): string | null {
  return value == null ? null : sha256(value);
}

function expectedHorizon(raw: string): CursorHorizon {
  const value = new URL(raw, BACKEND_URL).searchParams.get('horizon') ?? '24h';
  if (!CURSOR_HORIZONS.includes(value as CursorHorizon)) {
    throw new Error(`unsupported cursor horizon ${value}`);
  }
  return value as CursorHorizon;
}

function decodeCursor(cursor: string): z.infer<typeof CursorPayloadSchema> {
  let parsed: unknown;
  try {
    parsed = JSON.parse(Buffer.from(cursor, 'base64url').toString('utf8'));
  } catch (error) {
    throw new Error(`cursor is not valid base64url JSON: ${String(error)}`);
  }
  const payload = CursorPayloadSchema.parse(parsed);
  const expectedFields =
    PHASE === 'candidate'
      ? [...CURSOR_ORIGINAL_FIELDS, 'horizon'].sort()
      : [...CURSOR_ORIGINAL_FIELDS].sort();
  const actualFields = Object.keys(parsed as JsonObject).sort();
  if (canonical(actualFields) !== canonical(expectedFields)) {
    throw new Error(
      `${PHASE} cursor fields ${canonical(actualFields)} do not match ${canonical(expectedFields)}`,
    );
  }
  return payload;
}

function cursorOriginalFields(
  cursor: string,
  horizon: CursorHorizon,
): Omit<z.infer<typeof CursorPayloadSchema>, 'horizon'> {
  const payload = decodeCursor(cursor);
  if (PHASE === 'candidate' && payload.horizon !== horizon) {
    throw new Error(
      `candidate cursor horizon ${String(payload.horizon)} does not match ${horizon}`,
    );
  }
  if (PHASE === 'baseline' && payload.horizon !== undefined) {
    throw new Error('baseline cursor unexpectedly contains a horizon tag');
  }
  if (horizon === 'all' && payload.horizon_start_ms !== null) {
    throw new Error('all cursor must have a null horizon_start_ms');
  }
  if (horizon !== 'all' && payload.horizon_start_ms === null) {
    throw new Error(`${horizon} cursor must have a numeric horizon_start_ms`);
  }
  const { horizon: _horizon, ...original } = payload;
  return original;
}

function cursorEvidence(
  cursor: string | null,
  horizon: CursorHorizon,
): {
  originalFieldsSha: string | null;
  horizon: CursorHorizon | null;
} {
  if (cursor === null) return { originalFieldsSha: null, horizon: null };
  const original = cursorOriginalFields(cursor, horizon);
  return {
    originalFieldsSha: sha256Json(original),
    horizon: PHASE === 'candidate' ? horizon : null,
  };
}

async function waitPastCursorRequestSecond(
  page: Page,
  cursor: string,
  horizon: '24h' | '7d',
): Promise<void> {
  const original = cursorOriginalFields(cursor, horizon);
  if (original.horizon_start_ms === null) {
    throw new Error(`${horizon} cursor has no request-time anchor`);
  }
  const requestNowMs = original.horizon_start_ms + HORIZON_DURATION_MS[horizon];
  await page.waitForTimeout(Math.max(0, requestNowMs + 1_050 - Date.now()));
}

function responseError(body: unknown): unknown {
  return body !== null && typeof body === 'object' && 'error' in body
    ? body.error
    : undefined;
}

function iso(epochMs = Date.now()): string {
  return new Date(epochMs).toISOString();
}

function appendImmutableJsonl(file: string, record: JsonObject): void {
  const descriptor = openSync(file, 'a', 0o600);
  try {
    appendFileSync(descriptor, `${canonical(record)}\n`, { encoding: 'utf8' });
  } finally {
    closeSync(descriptor);
  }
}

function evidenceUrl(raw: string): {
  display: string;
  cursorSha: string | null;
} {
  const url = new URL(raw);
  const cursor = url.searchParams.get('cursor');
  const id = url.searchParams.get('id');
  if (cursor !== null)
    url.searchParams.set('cursor', `<sha256:${sha256(cursor)}>`);
  if (id !== null) url.searchParams.set('id', `<sha256:${sha256(id)}>`);
  return { display: url.toString(), cursorSha: sha256Nullable(cursor) };
}

function jsonBody(bytes: Buffer): unknown {
  try {
    return JSON.parse(bytes.toString('utf8'));
  } catch {
    return { _non_json_body_sha256: sha256(bytes), _body_bytes: bytes.length };
  }
}

function keepaliveKind(url: URL): 'summary' | 'list' | 'detail' | null {
  const prefix = '/admin/v1/principals/';
  if (
    !url.pathname.startsWith(prefix) ||
    !url.pathname.includes('/cache-keepalive')
  )
    return null;
  const suffix = url.pathname.split('/cache-keepalive')[1];
  if (suffix === '/detail' && url.searchParams.has('id')) return 'detail';
  if (suffix && suffix !== '/') return null;
  return url.searchParams.get('limit') === '0' ? 'summary' : 'list';
}

class BrowserNetworkRecorder {
  private pending = new Set<Promise<void>>();
  private failures: unknown[] = [];
  readonly observations: JsonObject[] = [];

  constructor(
    private readonly page: Page,
    private readonly caseId: string,
  ) {
    page.on('response', (response) => {
      const task = this.capture(response)
        .catch((error: unknown) => {
          this.failures.push(error);
        })
        .finally(() => this.pending.delete(task));
      this.pending.add(task);
    });
  }

  private async capture(response: Response): Promise<void> {
    const url = new URL(response.url());
    const kind = keepaliveKind(url);
    if (!kind) return;
    const request = response.request();
    const timing = request.timing();
    const bytes = Buffer.from(await response.body());
    const body = jsonBody(bytes);
    let nextCursor: string | null = null;
    if (body !== null && typeof body === 'object' && 'next_cursor' in body) {
      const candidate = body.next_cursor;
      if (candidate === null || typeof candidate === 'string')
        nextCursor = candidate;
    }
    const cursorMetadata =
      kind === 'list'
        ? cursorEvidence(nextCursor, expectedHorizon(response.url()))
        : { originalFieldsSha: null, horizon: null };
    const safeUrl = evidenceUrl(response.url());
    const responseStart =
      timing.responseStart >= 0 ? timing.responseStart : null;
    const requestStart = timing.startTime > 0 ? timing.startTime : Date.now();
    const record: JsonObject = {
      case_id: this.caseId,
      run_id: randomUUID(),
      phase: PHASE,
      engine: ENGINE,
      sample: null,
      cache_state: 'browser',
      runtime_profile: dataset.runtime_profile,
      started_at_utc: iso(requestStart),
      ended_at_utc: iso(),
      request: {
        method: request.method(),
        kind,
        exact_url_or_redacted_sha256: safeUrl.display,
        cursor_in_sha256: safeUrl.cursorSha,
      },
      response: {
        http_status: response.status(),
        canonical_body_sha256: sha256Json(body),
        body_bytes: bytes.length,
        cursor_out_sha256: sha256Nullable(nextCursor),
        cursor_out_original_fields_sha256: cursorMetadata.originalFieldsSha,
        cursor_out_horizon: cursorMetadata.horizon,
        ttfb_ms:
          responseStart === null
            ? null
            : Math.round(responseStart * 1_000) / 1_000,
        wall_ms: Math.max(
          0,
          Math.round((Date.now() - requestStart) * 1_000) / 1_000,
        ),
      },
      ui: null,
      backend: {
        sql_calls: null,
        sql_time_ms: null,
        pool_wait_ms: null,
        plan_artifact: null,
      },
    };
    this.observations.push(record);
    appendImmutableJsonl(RAW_JSONL, record);
  }

  async flush(): Promise<void> {
    await Promise.all([...this.pending]);
    if (this.failures.length > 0) {
      const failures = this.failures.splice(0);
      throw new AggregateError(failures, 'browser network evidence capture failed');
    }
  }
}

const recorders = new WeakMap<Page, BrowserNetworkRecorder>();
const tracePaths = new WeakMap<BrowserContext, string>();

test.beforeEach(async ({ page, context }, testInfo) => {
  await page.goto(WEB_URL);
  const required = page.getByRole('heading', { name: 'Admin token required' });
  const tokenFormVisible = await required
    .waitFor({ state: 'visible', timeout: 10_000 })
    .then(() => true)
    .catch(() => false);
  if (tokenFormVisible) {
    const token = adminToken();
    if (!token)
      throw new Error(
        'admin token is required; set KEEPALIVE_ADMIN_TOKEN_FILE',
      );
    await page.getByLabel('Bearer token').fill(token);
    await page.getByRole('button', { name: 'Sign in' }).click();
    await expect(required).toBeHidden();
  }
  const caseId = caseIdFromTitle(testInfo.title);
  const runDir = path.join(
    EVIDENCE_DIR,
    caseId,
    `${ENGINE}-${PHASE}-${randomUUID()}`,
  );
  mkdirSync(runDir, { recursive: true });
  const tracePath = path.join(runDir, 'trace.zip');
  await context.tracing.start({
    screenshots: true,
    snapshots: true,
    sources: true,
  });
  tracePaths.set(context, tracePath);
  recorders.set(page, new BrowserNetworkRecorder(page, caseId));
});

test.afterEach(async ({ page, context }, testInfo) => {
  await recorders.get(page)?.flush();
  const caseId = caseIdFromTitle(testInfo.title);
  const screenshotDir = path.join(EVIDENCE_DIR, caseId);
  mkdirSync(screenshotDir, { recursive: true });
  let screenshotPath: string | null = path.join(
    screenshotDir,
    `${ENGINE}-${PHASE}-test-end-${randomUUID()}.png`,
  );
  let screenshotError: string | null = null;
  try {
    await page.screenshot({
      path: screenshotPath ?? undefined,
      fullPage: false,
    });
  } catch (error) {
    screenshotPath = null;
    screenshotError = error instanceof Error ? error.message : String(error);
  }
  const tracePath = tracePaths.get(context);
  if (tracePath) {
    await context.tracing.stop({ path: tracePath });
    sanitizeTrace(tracePath);
  }
  appendImmutableJsonl(RAW_JSONL, {
    case_id: caseId,
    run_id: randomUUID(),
    phase: PHASE,
    engine: ENGINE,
    sample: null,
    cache_state: 'browser_test_end',
    runtime_profile: dataset.runtime_profile,
    started_at_utc: iso(),
    ended_at_utc: iso(),
    request: {
      method: 'TEST_END_OBSERVATION',
      exact_url_or_redacted_sha256: page.url(),
      cursor_in_sha256: null,
    },
    response: {
      http_status: null,
      canonical_body_sha256: null,
      body_bytes: null,
      cursor_out_sha256: null,
      ttfb_ms: null,
      wall_ms: null,
    },
    ui: {
      observed_at_utc: iso(),
      visible_row_ids_sha256: sha256Json(
        await visibleIds(page).catch(() => []),
      ),
      screenshot_path: screenshotPath,
      screenshot_error: screenshotError,
      test_status: testInfo.status,
      expected_status: testInfo.expectedStatus,
      trace_path: tracePath ?? null,
    },
    backend: {
      sql_calls: null,
      sql_time_ms: null,
      pool_wait_ms: null,
      plan_artifact: null,
    },
  });
});

function caseIdFromTitle(title: string): string {
  const match = /(?:CUR|UI|PERF|FLOW)-\d{2}/.exec(title);
  if (!match) throw new Error(`test title lacks QA ID: ${title}`);
  return match[0];
}

async function openPrincipal(
  page: Page,
  key: keyof FixtureManifest['principals'],
): Promise<void> {
  await page.goto(
    `${WEB_URL}/principals?selectedId=${manifest.principals[key]}`,
  );
  await expect(
    page.getByRole('heading', { name: manifest.principal_names[key] }),
  ).toBeVisible();
  await expect(page.getByTestId('cache-keepalive-card')).toBeVisible();
}

function listResponseMatches(
  response: Response,
  principalId: string,
  horizon: string,
  filter = 'visible',
): boolean {
  const url = new URL(response.url());
  if (response.request().method() !== 'GET') return false;
  if (url.pathname !== `/admin/v1/principals/${principalId}/cache-keepalive`)
    return false;
  if (url.searchParams.has('limit')) return false;
  if ((url.searchParams.get('horizon') ?? '24h') !== horizon) return false;
  if (filter === 'all')
    return !url.searchParams.has('status') && !url.searchParams.has('error');
  if (filter === 'error')
    return (
      url.searchParams.get('error') === 'true' &&
      !url.searchParams.has('status')
    );
  return (
    url.searchParams.get('status') === filter && !url.searchParams.has('error')
  );
}

function summaryResponseMatches(
  response: Response,
  principalId: string,
): boolean {
  const url = new URL(response.url());
  return (
    response.request().method() === 'GET' &&
    url.pathname === `/admin/v1/principals/${principalId}/cache-keepalive` &&
    url.searchParams.get('limit') === '0'
  );
}

async function openDrawer(
  page: Page,
  key: keyof FixtureManifest['principals'] = 'high_ui',
): Promise<Response> {
  await openPrincipal(page, key);
  const principal = manifest.principals[key];
  const response = page.waitForResponse((item) =>
    listResponseMatches(item, principal, '24h'),
  );
  await page
    .getByTestId('cache-keepalive-card')
    .getByRole('button', { name: 'Sessions' })
    .click();
  const received = await response;
  expect(received.status()).toBe(200);
  await expect(drawer(page)).toBeVisible();
  return received;
}

function drawer(page: Page) {
  return page.getByRole('dialog', { name: 'Cache keepalive sessions' });
}

function horizonRadio(page: Page, label: '24h' | '7d' | 'All time') {
  return drawer(page)
    .getByRole('radiogroup', { name: 'Time range' })
    .getByRole('radio', { name: label, exact: true });
}

function sessionRow(page: Page, id: string) {
  return drawer(page).locator(`button[data-session-id=${JSON.stringify(id)}]`);
}

async function visibleIds(page: Page): Promise<string[]> {
  return drawer(page)
    .locator('button[data-session-id]')
    .evaluateAll((nodes) =>
      nodes.map((node) => node.getAttribute('data-session-id') ?? ''),
    );
}

function groupedIds(
  groups: z.infer<typeof KeepaliveListBodySchema>['groups'],
  rows: z.infer<typeof KeepaliveListBodySchema>['rows'],
): string[] {
  const byGroup = new Map<string, string[]>();
  for (const row of rows) {
    const ids = byGroup.get(row.group_key);
    if (ids) ids.push(row.id);
    else byGroup.set(row.group_key, [row.id]);
  }
  return (groups ?? []).flatMap((group) => byGroup.get(group.key) ?? []);
}

async function directRequest(
  caseId: string,
  method: 'GET' | 'PUT',
  apiPath: string,
  options: { body?: unknown; ifMatch?: number } = {},
): Promise<{ status: number; body: unknown; bytes: Buffer; headers: Headers }> {
  const token = adminToken();
  const headers = new Headers({ Accept: 'application/json' });
  if (token) headers.set('Authorization', `Bearer ${token}`);
  if (options.body !== undefined)
    headers.set('Content-Type', 'application/json');
  if (options.ifMatch !== undefined)
    headers.set('If-Match', `W/"${options.ifMatch}"`);
  const startedAt = Date.now();
  const started = performance.now();
  const response = await fetch(`${BACKEND_URL}${apiPath}`, {
    method,
    headers,
    body: options.body === undefined ? undefined : JSON.stringify(options.body),
  });
  const ttfb = performance.now() - started;
  const bytes = Buffer.from(await response.arrayBuffer());
  const wall = performance.now() - started;
  const body = jsonBody(bytes);
  let nextCursor: string | null = null;
  if (body !== null && typeof body === 'object' && 'next_cursor' in body) {
    const candidate = body.next_cursor;
    if (candidate === null || typeof candidate === 'string')
      nextCursor = candidate;
  }
  const cursorMetadata =
    nextCursor === null
      ? { originalFieldsSha: null, horizon: null }
      : cursorEvidence(nextCursor, expectedHorizon(apiPath));
  const safeUrl = evidenceUrl(`${BACKEND_URL}${apiPath}`);
  appendImmutableJsonl(RAW_JSONL, {
    case_id: caseId,
    run_id: randomUUID(),
    phase: PHASE,
    engine: ENGINE,
    sample: null,
    cache_state: 'independent_direct',
    runtime_profile: dataset.runtime_profile,
    started_at_utc: iso(startedAt),
    ended_at_utc: iso(),
    request: {
      method,
      exact_url_or_redacted_sha256: safeUrl.display,
      cursor_in_sha256: safeUrl.cursorSha,
    },
    response: {
      http_status: response.status,
      canonical_body_sha256: sha256Json(body),
      body_bytes: bytes.length,
      cursor_out_sha256: sha256Nullable(nextCursor),
      cursor_out_original_fields_sha256: cursorMetadata.originalFieldsSha,
      cursor_out_horizon: cursorMetadata.horizon,
      ttfb_ms: Math.round(ttfb * 1_000) / 1_000,
      wall_ms: Math.round(wall * 1_000) / 1_000,
    },
    ui: null,
    backend: {
      sql_calls: null,
      sql_time_ms: null,
      pool_wait_ms: null,
      plan_artifact: null,
    },
  });
  return { status: response.status, body, bytes, headers: response.headers };
}

async function uiObservation(
  page: Page,
  caseId: string,
  label: string,
  startedAt: number,
  firstPaintMs: number,
  stablePaintMs: number,
): Promise<void> {
  const runId = randomUUID();
  const directory = path.join(EVIDENCE_DIR, caseId);
  mkdirSync(directory, { recursive: true });
  const screenshotPath = path.join(
    directory,
    `${ENGINE}-${PHASE}-${label}-${runId}.png`,
  );
  await page.screenshot({ path: screenshotPath, fullPage: false });
  const ids = await visibleIds(page).catch(() => []);
  appendImmutableJsonl(RAW_JSONL, {
    case_id: caseId,
    run_id: runId,
    phase: PHASE,
    engine: ENGINE,
    sample: null,
    cache_state: 'browser_ui',
    runtime_profile: dataset.runtime_profile,
    started_at_utc: iso(startedAt),
    ended_at_utc: iso(),
    request: {
      method: 'DOM_OBSERVATION',
      exact_url_or_redacted_sha256: page.url(),
      cursor_in_sha256: null,
    },
    response: {
      http_status: null,
      canonical_body_sha256: null,
      body_bytes: null,
      cursor_out_sha256: null,
      ttfb_ms: null,
      wall_ms: null,
    },
    ui: {
      observed_at_utc: iso(),
      first_paint_ms: Math.round(firstPaintMs * 1_000) / 1_000,
      stable_paint_ms: Math.round(stablePaintMs * 1_000) / 1_000,
      visible_row_ids_sha256: sha256Json(ids),
      screenshot_path: screenshotPath,
      label,
    },
    backend: {
      sql_calls: null,
      sql_time_ms: null,
      pool_wait_ms: null,
      plan_artifact: null,
    },
  });
}

function applyMutation(
  caseId: string,
  mutation: 'bump-summary' | 'reorder' | 'late-turn' | 'reactivate' | 'cleanup',
): void {
  const completed = spawnSync(
    PYTHON,
    [
      RUNNER,
      'evidence',
      '--manifest',
      MANIFEST_PATH,
      '--engine',
      ENGINE,
      '--phase',
      PHASE,
      '--mutation',
      mutation,
      '--case-id',
      caseId,
      '--records',
      MUTATION_JSONL,
    ],
    { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] },
  );
  if (completed.status !== 0)
    throw new Error(`fixture mutation failed: ${completed.stderr.trim()}`);
}

async function selectHorizon(
  page: Page,
  value: CursorHorizon,
): Promise<Response> {
  const label = value === 'all' ? 'All time' : value;
  const response = page.waitForResponse((item) =>
    listResponseMatches(item, manifest.principals.high_ui, value),
  );
  await horizonRadio(page, label).click();
  return response;
}

function keepaliveDetailPath(principal: string, id: string): string {
  const params = new URLSearchParams({ id });
  return `/admin/v1/principals/${principal}/cache-keepalive/detail?${params}`;
}

async function clickRow(
  page: Page,
  id: string,
  principal = manifest.principals.low,
): Promise<Response> {
  const expectedUrl = new URL(keepaliveDetailPath(principal, id), BACKEND_URL);
  const response = page.waitForResponse((item) => {
    const url = new URL(item.url());
    return (
      item.request().method() === 'GET' &&
      url.pathname === expectedUrl.pathname &&
      url.searchParams.get('id') === expectedUrl.searchParams.get('id')
    );
  });
  await sessionRow(page, id).click();
  const received = await response;
  expect(new URL(received.request().url()).searchParams.get('id')).toBe(id);
  return received;
}

async function pollResponse(
  page: Page,
  predicate: (response: Response) => boolean,
): Promise<Response> {
  return page.waitForResponse(predicate, { timeout: POLL_TIMEOUT_MS });
}

async function setDocumentVisibility(
  page: Page,
  state: 'visible' | 'hidden',
): Promise<void> {
  await page.evaluate((nextState) => {
    Object.defineProperty(document, 'visibilityState', {
      configurable: true,
      get: () => nextState,
    });
    Object.defineProperty(document, 'hidden', {
      configurable: true,
      get: () => nextState === 'hidden',
    });
    document.dispatchEvent(new Event('visibilitychange'));
  }, state);
}

async function networkCount(page: Page, durationMs: number): Promise<number> {
  let count = 0;
  const listener = (response: Response) => {
    if (keepaliveKind(new URL(response.url()))) count += 1;
  };
  page.on('response', listener);
  await page.waitForTimeout(durationMs);
  page.off('response', listener);
  return count;
}

async function fullDirectPagination(
  caseId: string,
  principalId: string,
  horizon: CursorHorizon,
  filter: 'all' | 'visible',
): Promise<{ ids: string[]; pageCount: number }> {
  let cursor: string | null = null;
  let pageCount = 0;
  const seenCursors = new Set<string>();
  const ids: string[] = [];
  let frozenHorizonStart: number | null | undefined;
  while (true) {
    const params = new URLSearchParams({ horizon, status: filter });
    if (cursor) params.set('cursor', cursor);
    const response = await directRequest(
      caseId,
      'GET',
      `/admin/v1/principals/${principalId}/cache-keepalive?${params}`,
    );
    expect(response.status).toBe(200);
    const body = KeepaliveListBodySchema.parse(response.body);
    ids.push(...body.rows.map((row) => row.id));
    pageCount += 1;
    if (body.next_cursor === null) break;
    const original = cursorOriginalFields(body.next_cursor, horizon);
    frozenHorizonStart ??= original.horizon_start_ms;
    expect(original.horizon_start_ms).toBe(frozenHorizonStart);
    if (seenCursors.has(body.next_cursor)) {
      throw new Error(
        'direct pagination cursor cycle detected before terminal null',
      );
    }
    expect(sha256(body.next_cursor)).not.toBe(sha256Nullable(cursor));
    seenCursors.add(body.next_cursor);
    cursor = body.next_cursor;
  }
  return { ids, pageCount };
}

test('CUR-01 keeps 24h and 7d UI page chains valid after the request clock advances', async ({
  page,
}) => {
  for (const horizon of ['24h', '7d'] as const) {
    let firstResponse = await openDrawer(page);
    if (horizon === '7d') firstResponse = await selectHorizon(page, '7d');
    expect(firstResponse.status()).toBe(200);
    const firstBody = KeepaliveListBodySchema.parse(await firstResponse.json());
    expect(firstBody.next_cursor).not.toBeNull();
    const firstCursor = firstBody.next_cursor!;
    const firstOriginal = cursorOriginalFields(firstCursor, horizon);
    await waitPastCursorRequestSecond(page, firstCursor, horizon);
    const responsePromise = page.waitForResponse((response) => {
      const url = new URL(response.url());
      return (
        listResponseMatches(
          response,
          manifest.principals.high_ui,
          horizon,
        ) && url.searchParams.get('cursor') === firstCursor
      );
    });
    await drawer(page)
      .getByRole('button', { name: 'Load more sessions', exact: true })
      .click();
    const secondResponse = await responsePromise;
    const secondBody = await secondResponse.json();
    if (PHASE === 'baseline') {
      expect(secondResponse.status()).toBe(400);
      expect(responseError(secondBody)).toBe('invalid_input');
    } else {
      expect(secondResponse.status()).toBe(200);
      const secondPage = KeepaliveListBodySchema.parse(secondBody);
      expect(secondPage.next_cursor).not.toBeNull();
      const secondOriginal = cursorOriginalFields(
        secondPage.next_cursor!,
        horizon,
      );
      expect(secondOriginal.horizon_start_ms).toBe(
        firstOriginal.horizon_start_ms,
      );
    }
  }
});

test('CUR-02 keeps valid all pagination and rejects horizon, principal, and filter mismatches', async () => {
  const cursors = new Map<CursorHorizon, string>();
  for (const horizon of CURSOR_HORIZONS) {
    const response = await directRequest(
      'CUR-02',
      'GET',
      `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive?horizon=${horizon}&limit=1`,
    );
    expect(response.status).toBe(200);
    const body = KeepaliveListBodySchema.parse(response.body);
    expect(body.next_cursor).not.toBeNull();
    cursorOriginalFields(body.next_cursor!, horizon);
    cursors.set(horizon, body.next_cursor!);
  }

  const allCursor = cursors.get('all')!;
  const valid = await directRequest(
    'CUR-02',
    'GET',
    `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive?horizon=all&limit=1&cursor=${encodeURIComponent(allCursor)}`,
  );
  expect(valid.status).toBe(200);

  const boundedCursor = encodeURIComponent(cursors.get('24h')!);
  const mismatchPaths = [
    `/admin/v1/principals/${manifest.principals.empty}/cache-keepalive?horizon=24h&cursor=${boundedCursor}`,
    `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive?horizon=7d&cursor=${boundedCursor}`,
    `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive?horizon=24h&status=renewed&cursor=${boundedCursor}`,
  ];
  for (const apiPath of mismatchPaths) {
    const response = await directRequest('CUR-02', 'GET', apiPath);
    expect(response.status).toBe(400);
    expect(responseError(response.body)).toBe('invalid_input');
  }
});

test('CUR-03 keeps the first-page horizon anchor across repeated clock advances', async ({
  page,
}) => {
  const first = await directRequest(
    'CUR-03',
    'GET',
    `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive?horizon=24h&limit=1`,
  );
  expect(first.status).toBe(200);
  let cursor = KeepaliveListBodySchema.parse(first.body).next_cursor;
  expect(cursor).not.toBeNull();
  const frozenStart = cursorOriginalFields(cursor!, '24h').horizon_start_ms;

  for (let pageNumber = 2; pageNumber <= 5; pageNumber += 1) {
    await waitPastCursorRequestSecond(page, cursor!, '24h');
    const response = await directRequest(
      'CUR-03',
      'GET',
      `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive?horizon=24h&limit=1&cursor=${encodeURIComponent(cursor!)}`,
    );
    if (PHASE === 'baseline') {
      expect(response.status).toBe(400);
      expect(responseError(response.body)).toBe('invalid_input');
      return;
    }
    expect(response.status).toBe(200);
    cursor = KeepaliveListBodySchema.parse(response.body).next_cursor;
    expect(cursor).not.toBeNull();
    expect(cursorOriginalFields(cursor!, '24h').horizon_start_ms).toBe(
      frozenStart,
    );
  }
});

test('UI-01 renders four metrics and flashes only a changed value from the actual summary', async ({
  page,
}) => {
  const started = Date.now();
  const paintStarted = performance.now();
  await openPrincipal(page, 'high_ui');
  const firstPaint = performance.now() - paintStarted;
  const card = page.getByTestId('cache-keepalive-card');
  await expect(card.getByText('Renewing now', { exact: true })).toBeVisible();
  await expect(
    card.getByText('Sessions (last 5m)', { exact: true }),
  ).toBeVisible();
  await expect(
    card.getByText('Successful renewals · 24h', { exact: true }),
  ).toBeVisible();
  await expect(
    card.getByText('Cost saved · 24h', { exact: true }),
  ).toBeVisible();
  const metrics = card.getByTestId('cache-keepalive-metric-value');
  await expect(metrics).toHaveCount(4);
  await expect(metrics.first()).toHaveAttribute('aria-busy', 'false');
  await expect(card.locator('.flash-text-active')).toHaveCount(0);
  const before = await metrics.allTextContents();
  await page.evaluate(() => {
    const root = document.querySelector('[data-testid="cache-keepalive-card"]');
    if (!root) throw new Error('cache keepalive card is not mounted');
    const metricElements = Array.from(
      root.querySelectorAll<HTMLElement>(
        '[data-testid="cache-keepalive-metric-value"]',
      ),
    );
    const values = () =>
      metricElements.map((element) => element.textContent ?? '');
    let previousValues = values();
    let previousFlashes = metricElements.map((element) =>
      element.classList.contains('flash-text-active'),
    );
    const events: Array<{
      kind: 'value' | 'flash-on' | 'flash-off';
      observed_at_ms: number;
      observed_at_performance_ms: number;
      index: number;
      value: string;
      previous_value?: string;
    }> = [];
    const observer = new MutationObserver(() => {
      const nextValues = values();
      const nextFlashes = metricElements.map((element) =>
        element.classList.contains('flash-text-active'),
      );
      const observedAtMs = Date.now();
      const observedAtPerformanceMs = performance.now();
      for (let index = 0; index < metricElements.length; index += 1) {
        if (nextValues[index] !== previousValues[index]) {
          events.push({
            kind: 'value',
            observed_at_ms: observedAtMs,
            observed_at_performance_ms: observedAtPerformanceMs,
            index,
            value: nextValues[index],
            previous_value: previousValues[index],
          });
        }
        if (nextFlashes[index] !== previousFlashes[index]) {
          events.push({
            kind: nextFlashes[index] ? 'flash-on' : 'flash-off',
            observed_at_ms: observedAtMs,
            observed_at_performance_ms: observedAtPerformanceMs,
            index,
            value: nextValues[index],
          });
        }
      }
      previousValues = nextValues;
      previousFlashes = nextFlashes;
    });
    observer.observe(root, {
      attributes: true,
      attributeFilter: ['class'],
      characterData: true,
      childList: true,
      subtree: true,
    });
    Object.assign(window, {
      __keepaliveMetricProbe: {
        events,
        installed_at_ms: Date.now(),
        initial_values: previousValues,
      },
    });
  });
  await directRequest(
    'UI-01',
    'GET',
    `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive?limit=0`,
  );
  const flashStartedAt = Date.now();
  applyMutation('UI-01', 'bump-summary');
  const changedResponse = await pollResponse(page, (response) =>
    summaryResponseMatches(response, manifest.principals.high_ui),
  );
  const changedList = KeepaliveListBodySchema.parse(
    await changedResponse.json(),
  );
  const changedSummary = changedList.summary;
  await expect
    .poll(() =>
      page.evaluate(() => {
        const instrumentedWindow = window as typeof window & {
          __keepaliveMetricProbe: {
            events: Array<{ kind: string }>;
          };
        };
        return instrumentedWindow.__keepaliveMetricProbe.events.filter(
          (event) => event.kind === 'value',
        ).length;
      }),
    )
    .toBe(1);
  await expect
    .poll(() =>
      page.evaluate(() => {
        const instrumentedWindow = window as typeof window & {
          __keepaliveMetricProbe: {
            events: Array<{ kind: string }>;
          };
        };
        return instrumentedWindow.__keepaliveMetricProbe.events.filter(
          (event) => event.kind === 'flash-on',
        ).length;
      }),
    )
    .toBe(1);
  const changedEvents = await page.evaluate(() => {
    const instrumentedWindow = window as typeof window & {
      __keepaliveMetricProbe: {
        events: Array<{
          kind: 'value' | 'flash-on' | 'flash-off';
          observed_at_ms: number;
          observed_at_performance_ms: number;
          index: number;
          value: string;
          previous_value?: string;
        }>;
      };
    };
    return instrumentedWindow.__keepaliveMetricProbe.events;
  });
  const valueEvent = changedEvents.find((event) => event.kind === 'value');
  const flashEvent = changedEvents.find((event) => event.kind === 'flash-on');
  expect(valueEvent).toBeDefined();
  expect(flashEvent).toBeDefined();
  expect(flashEvent!.index).toBe(valueEvent!.index);
  expect(flashEvent!.value).toBe(valueEvent!.value);
  expect(valueEvent!.previous_value).toBe(before[valueEvent!.index]);
  const after = await metrics.allTextContents();
  if (changedSummary === null || changedSummary.cost_saved === null) {
    throw new Error('summary response unexpectedly omitted overview metrics');
  }
  expect(after).toEqual([
    changedSummary.renewing_now.toLocaleString('en-US'),
    changedSummary.sessions_last_5m.toLocaleString('en-US'),
    changedSummary.retained_successful_hits.toLocaleString('en-US'),
    `${changedSummary.cost_saved < 0 ? '−' : ''}$${Math.abs(changedSummary.cost_saved).toFixed(2)}`,
  ]);
  expect(
    after
      .map((value, index) => ({ before: before[index], index, value }))
      .filter(({ before: previousValue, value }) => previousValue !== value),
  ).toEqual([
    {
      before: valueEvent!.previous_value,
      index: valueEvent!.index,
      value: valueEvent!.value,
    },
  ]);
  await expect
    .poll(() =>
      page.evaluate(() => {
        const instrumentedWindow = window as typeof window & {
          __keepaliveMetricProbe: {
            events: Array<{ kind: string }>;
          };
        };
        return instrumentedWindow.__keepaliveMetricProbe.events.filter(
          (event) => event.kind === 'flash-off',
        ).length;
      }),
    )
    .toBe(1);
  const repeatMarker = await page.evaluate(() => {
    const instrumentedWindow = window as typeof window & {
      __keepaliveMetricProbe: { events: unknown[] };
    };
    return instrumentedWindow.__keepaliveMetricProbe.events.length;
  });
  const repeatedResponse = await pollResponse(page, (response) =>
    summaryResponseMatches(response, manifest.principals.high_ui),
  );
  const repeatedList = KeepaliveListBodySchema.parse(
    await repeatedResponse.json(),
  );
  const repeatedSummary = repeatedList.summary;
  expect(repeatedSummary).toEqual(changedSummary);
  await page.evaluate(
    () =>
      new Promise<void>((resolve) => {
        requestAnimationFrame(() => resolve());
      }),
  );
  const repeatedObservation = await page.evaluate((marker) => {
    const instrumentedWindow = window as typeof window & {
      __keepaliveMetricProbe: {
        events: Array<{
          kind: string;
          observed_at_ms: number;
          observed_at_performance_ms: number;
          index: number;
          value: string;
        }>;
      };
    };
    return {
      observed_at_ms: Date.now(),
      values: Array.from(
        document.querySelectorAll<HTMLElement>(
          '[data-testid="cache-keepalive-card"] [data-testid="cache-keepalive-metric-value"]',
        ),
      ).map((element) => element.textContent ?? ''),
      events: instrumentedWindow.__keepaliveMetricProbe.events.slice(marker),
    };
  }, repeatMarker);
  expect(repeatedObservation.values).toEqual(after);
  expect(
    repeatedObservation.events.filter(
      (event) => event.kind === 'value' || event.kind === 'flash-on',
    ),
  ).toEqual([]);
  appendImmutableJsonl(RAW_JSONL, {
    case_id: 'UI-01',
    run_id: randomUUID(),
    phase: PHASE,
    engine: ENGINE,
    sample: null,
    cache_state: 'browser_ui',
    runtime_profile: dataset.runtime_profile,
    started_at_utc: iso(flashStartedAt),
    ended_at_utc: iso(repeatedObservation.observed_at_ms),
    request: {
      method: 'DOM_OBSERVATION',
      exact_url_or_redacted_sha256: evidenceUrl(page.url()).display,
      cursor_in_sha256: null,
    },
    response: {
      http_status: null,
      canonical_body_sha256: null,
      body_bytes: null,
      cursor_out_sha256: null,
      ttfb_ms: null,
      wall_ms: null,
    },
    ui: {
      record_type: 'metric_flash_observation',
      changed_summary: changedSummary,
      repeated_summary: repeatedSummary,
      observed_at_utc: iso(repeatedObservation.observed_at_ms),
      changed_events: changedEvents,
      repeated_same_value: repeatedObservation,
    },
    backend: {
      sql_calls: null,
      sql_time_ms: null,
      pool_wait_ms: null,
      plan_artifact: null,
    },
  });
  await uiObservation(
    page,
    'UI-01',
    'summary-flash',
    started,
    firstPaint,
    performance.now() - paintStarted,
  );
});

test('UI-02 preserves the real stale-revision 409 toggle behavior', async ({
  page,
}) => {
  await openPrincipal(page, 'low');
  const toggle = page.getByRole('switch', { name: 'Toggle cache keepalive' });
  await expect(toggle).toBeVisible();
  await expect(toggle).toBeChecked();
  const principalPath = `/admin/v1/principals/${manifest.principals.low}`;
  const settingsPath = `${principalPath}/cache-keepalive`;
  const initial = await directRequest('UI-02', 'GET', principalPath);
  expect(initial.status).toBe(200);
  const current = PrincipalDetailBodySchema.parse(initial.body);
  expect(current.id).toBe(manifest.principals.low);
  expect(current.cache_keepalive.enabled).toBe(true);
  const bump = await directRequest('UI-02', 'PUT', settingsPath, {
    body: { cache_keepalive: current.cache_keepalive },
    ifMatch: current.revision,
  });
  expect(bump.status).toBe(200);
  const updated = PrincipalDetailBodySchema.parse(bump.body);
  expect(updated.revision).toBeGreaterThan(current.revision);
  expect(updated.cache_keepalive).toEqual(current.cache_keepalive);
  const pending = page.waitForResponse(
    (response) =>
      response.request().method() === 'PUT' &&
      new URL(response.url()).pathname === settingsPath,
  );
  await expect(toggle).toBeEnabled();
  await toggle.focus();
  await expect(toggle).toBeFocused();
  await toggle.press('Space');
  const conflict = await pending;
  expect(await conflict.request().headerValue('if-match')).toBe(
    `W/"${current.revision}"`,
  );
  expect(conflict.status()).toBe(409);
  expect(await conflict.json()).toMatchObject({
    error: 'stale_revision',
    current_revision: updated.revision,
  });
  await expect(
    page.locator('[data-sonner-toast][data-type="error"][data-front="true"]'),
  ).toBeVisible();
  await expect(toggle).toBeChecked();
  const sdk = uiSdkFor(page);
  if (await sdk.available()) {
    await expect
      .poll(() =>
        sdk.read({ component: 'switch', label: 'Toggle cache keepalive' }),
      )
      .toMatchObject([{ component: 'switch', checked: true }]);

    if (PHASE === 'candidate') {
      // Unlike the card switch, this switch edits only a local draft.
      await page.getByTestId('cache-keepalive-card').getByRole('button', {
        name: 'Settings',
        exact: true,
      }).click();
      const settings = page.getByRole('dialog', { name: 'Cache keepalive settings' });
      const draft = settings.getByRole('switch', { name: 'Cache keepalive enabled' });
      await expect(draft).toBeChecked();
      const target = { component: 'switch', label: 'Cache keepalive enabled' };
      await expect.poll(() => sdk.read(target)).toMatchObject([{ checked: true }]);
      const [{ ref }] = await sdk.read(target);
      expect(await sdk.act({
        target: { ...target, ref, state: { checked: true } },
        action: 'setChecked',
        args: [false],
      })).toEqual({ ok: true });
      await expect(draft).not.toBeChecked();
      await expect.poll(() => sdk.read({ ...target, ref })).toMatchObject([{ checked: false }]);
      expect(await sdk.changes()).toContainEqual({
        ref, component: 'switch', key: 'checked', source: 'agent', reason: 'imperative',
      });
      await page.keyboard.press('Escape');
      await expect(settings).toBeHidden();
      await expect(toggle).toBeChecked();
      await toggle.focus();
    }
  }
});

test('UI-03 distinguishes the horizon All control and sends exact horizon URLs', async ({
  page,
}) => {
  const started = Date.now();
  const paintStarted = performance.now();
  await openDrawer(page);
  const firstPaint = performance.now() - paintStarted;
  for (const horizon of ['7d', 'all', '24h'] as const) {
    const response = await selectHorizon(page, horizon);
    expect(response.status()).toBe(200);
    const body = KeepaliveListBodySchema.parse(await response.json());
    expect(body.summary).not.toBeNull();
    await expect(
      horizonRadio(page, horizon === 'all' ? 'All time' : horizon),
    ).toBeChecked();
    await expect(drawer(page).getByText('Net', { exact: true })).toBeVisible();
    await expect.poll(() => visibleIds(page)).toEqual(groupedIds(body.groups, body.rows));
  }
  await uiObservation(
    page,
    'UI-03',
    'horizon-controls',
    started,
    firstPaint,
    performance.now() - paintStarted,
  );
});

test('UI-04 verifies 21 wire horizon/filter combinations and all three UI horizons', async ({
  page,
}) => {
  const filters = ['all', 'renewed', 'scheduled', 'capped', 'expired', 'not_tracked', 'error'] as const;
  const first = await openDrawer(page);
  const sdk = uiSdkFor(page);
  const inspectSdk = PHASE === 'candidate' && await sdk.available();
  for (const horizon of CURSOR_HORIZONS) {
    const browser = horizon === '24h' ? first : await selectHorizon(page, horizon);
    expect(browser.status()).toBe(200);
    const visible = await directRequest(
      'UI-04',
      'GET',
      `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive?horizon=${horizon}&status=visible`,
    );
    expect(visible.status).toBe(200);
    const body = KeepaliveListBodySchema.parse(visible.body);
    const browserRows = KeepaliveListBodySchema.parse(await browser.json()).rows;
    expect(browserRows.map(({ id, state }) => ({ id, state }))).toEqual(
      body.rows.map(({ id, state }) => ({ id, state })),
    );
    await expect.poll(() => visibleIds(page)).toEqual(groupedIds(body.groups, body.rows));
    const horizonLabel = horizon === 'all' ? 'All time' : horizon;
    await expect(horizonRadio(page, horizonLabel)).toBeChecked();
    if (inspectSdk) {
      const selected = { component: 'radio', label: 'Time range', selectedLabel: horizonLabel };
      await expect.poll(() => sdk.read(selected)).toMatchObject([{ component: 'radio' }]);
      if (horizon !== '24h') {
        const [{ ref }] = await sdk.read(selected);
        const selections = (await sdk.changes()).filter((change) =>
          change.ref === ref && change.component === 'radio' && change.key === 'value' &&
          change.source === 'mouse' && change.reason === 'item-press');
        expect(selections).toHaveLength(horizon === '7d' ? 1 : 2);
      }
    }
    // The drawer shows visible sessions; the server still supports the original filter matrix.
    for (const filter of filters) {
      const params = new URLSearchParams({ horizon });
      if (filter === 'error') params.set('error', 'true');
      else if (filter !== 'all') params.set('status', filter);
      const direct = await directRequest(
        'UI-04',
        'GET',
        `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive?${params}`,
      );
      expect(direct.status).toBe(200);
      const { rows } = KeepaliveListBodySchema.parse(direct.body);
      expect(rows.length).toBeGreaterThan(0);
      if (filter === 'error') {
        for (const row of rows) expect(row.error).not.toBeNull();
      } else if (filter !== 'all') {
        for (const row of rows) expect(row.state).toBe(filter);
      }
    }
  }
});

test('UI-05 preserves row ID, state, error, P&L, and attempt semantics', async ({
  page,
}) => {
  await openDrawer(page);
  const direct = await directRequest(
    'UI-05',
    'GET',
    `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive?horizon=24h&status=visible`,
  );
  expect(direct.status).toBe(200);
  const { groups, rows } = KeepaliveListBodySchema.parse(direct.body);
  const labels: Record<string, string> = {
    renewed: 'Warm',
    scheduled: 'Warm',
    in_request: 'In use',
    capped: 'At limit',
    expired: 'Expired',
    cancelled: 'Returned',
    failed: 'Failed',
    not_tracked: 'Not tracked',
  };
  await expect.poll(() => visibleIds(page)).toEqual(groupedIds(groups, rows));
  for (const row of rows) {
    const item = sessionRow(page, row.id);
    const renewals = row.retained_renewals ?? row.attempts ?? 0;
    await expect(item.getByRole('status', { name: `Session state: ${labels[row.state]}` })).toBeVisible();
    await expect(item).toContainText(`${renewals} ${renewals === 1 ? 'renewal' : 'renewals'}`);
    const amount = row.net_pnl;
    const magnitude = Math.abs(amount ?? 0);
    const decimal = magnitude.toFixed(4);
    const net = amount === null
      ? '—'
      : magnitude < 0.00005
        ? '$0'
        : `${amount < 0 ? '−' : '+'}$${Number(decimal) >= 0.1 ? magnitude.toFixed(2) : decimal.replace(/0+$/, '').replace(/\.$/, '')}`;
    await expect(item.locator('[data-decimal-scope="item"]')).toHaveText(net);
  }
  // The error filter and selected detail agree on the retained dispatch error.
  const errors = await directRequest(
    'UI-05', 'GET',
    `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive?horizon=24h&error=true`,
  );
  expect(errors.status).toBe(200);
  const error = 'renewal dispatch unavailable';
  const errorId = 'ui-000005';
  expect(KeepaliveListBodySchema.parse(errors.body).rows).toEqual(
    expect.arrayContaining([expect.objectContaining({ id: errorId, error })]),
  );
  const detail = await clickRow(page, errorId, manifest.principals.high_ui);
  expect(detail.status()).toBe(200);
  expect(await detail.json()).toMatchObject({ id: errorId, error });
  await expect(page.getByTestId('session-detail-content')).toContainText(error);
});

test('UI-06 records live row reorder without losing the selected session', async ({
  page,
}) => {
  const initial = await openDrawer(page);
  const first = KeepaliveListBodySchema.parse(await initial.json());
  const reordered = ['ui-000000', 'ui-000001'];
  expect(first.rows.filter(({ id }) => reordered.includes(id)).map(({ id }) => id)).toEqual(reordered);
  const selectedId = reordered[0];
  await sessionRow(page, selectedId).click();
  await expect(sessionRow(page, selectedId)).toHaveAttribute('aria-current', 'true');
  const before = await visibleIds(page);
  const startedAt = Date.now();
  applyMutation('UI-06', 'reorder');
  const response = await pollResponse(page, (item) =>
    listResponseMatches(item, manifest.principals.high_ui, '24h'),
  );
  expect(response.status()).toBe(200);
  const updated = KeepaliveListBodySchema.parse(await response.json());
  expect(updated.rows.filter(({ id }) => reordered.includes(id)).map(({ id }) => id)).toEqual([...reordered].reverse());
  await expect.poll(() => visibleIds(page)).toEqual(groupedIds(updated.groups, updated.rows));
  await expect(sessionRow(page, selectedId)).toHaveAttribute('aria-current', 'true');
  await expect(page.getByTestId('session-detail-content').getByTitle(selectedId, { exact: true })).toBeVisible();
  const after = await visibleIds(page);
  const observedAt = iso();
  expect(new Set(after)).toEqual(new Set(before));
  appendImmutableJsonl(RAW_JSONL, {
    case_id: 'UI-06',
    run_id: randomUUID(),
    phase: PHASE,
    engine: ENGINE,
    sample: null,
    cache_state: 'browser_ui',
    runtime_profile: dataset.runtime_profile,
    started_at_utc: iso(startedAt),
    ended_at_utc: observedAt,
    request: {
      method: 'DOM_OBSERVATION',
      exact_url_or_redacted_sha256: evidenceUrl(page.url()).display,
      cursor_in_sha256: null,
    },
    response: {
      http_status: null,
      canonical_body_sha256: null,
      body_bytes: null,
      cursor_out_sha256: null,
      ttfb_ms: null,
      wall_ms: null,
    },
    ui: {
      record_type: 'row_reorder_observation',
      observed_at_utc: observedAt,
      reordered_ids_sha256: sha256Json(reordered),
      before_order_sha256: sha256Json(before),
      after_order_sha256: sha256Json(after),
    },
    backend: {
      sql_calls: null,
      sql_time_ms: null,
      pool_wait_ms: null,
      plan_artifact: null,
    },
  });
});

test('UI-07 reaches wire terminal pagination beyond 20 pages without a hard cap', async ({
  page,
}) => {
  await openDrawer(page);
  const initial = await selectHorizon(page, 'all');
  let body = KeepaliveListBodySchema.parse(await initial.json());
  const groups = body.groups;
  const uiRows = [...body.rows];
  let pageCount = 1;
  const seenCursors = new Set<string>();
  while (body.next_cursor !== null) {
    const expectedCursor = body.next_cursor;
    const responsePromise = page.waitForResponse((response) => {
      const url = new URL(response.url());
      return (
        listResponseMatches(
          response,
          manifest.principals.high_ui,
          'all',
        ) && url.searchParams.get('cursor') === expectedCursor
      );
    });
    if (seenCursors.has(body.next_cursor)) {
      throw new Error(
        'browser pagination cursor cycle detected before terminal null',
      );
    }
    seenCursors.add(body.next_cursor);
    await drawer(page)
      .getByRole('button', { name: 'Load more sessions', exact: true })
      .click();
    const response = await responsePromise;
    expect(response.status()).toBe(200);
    body = KeepaliveListBodySchema.parse(await response.json());
    expect(
      sha256Nullable(new URL(response.url()).searchParams.get('cursor')),
    ).toBe(sha256(expectedCursor));
    uiRows.push(...body.rows);
    await expect
      .poll(() => visibleIds(page).then((ids) => ids.length))
      .toBe(uiRows.length);
    pageCount += 1;
  }
  expect(pageCount).toBeGreaterThan(20);
  const uiIds = uiRows.map(({ id }) => id);
  expect(new Set(uiIds).size).toBe(uiIds.length);
  await expect(drawer(page).getByRole('button', { name: 'Load more sessions', exact: true })).toHaveCount(0);
  await expect.poll(() => visibleIds(page)).toEqual(groupedIds(groups, uiRows));
  const direct = await fullDirectPagination('UI-07', manifest.principals.high_ui, 'all', 'visible');
  expect(direct.pageCount).toBe(pageCount);
  expect(direct.ids).toEqual(uiIds);
  const unfiltered = await fullDirectPagination('UI-07', manifest.principals.high_ui, 'all', 'all');
  expect(unfiltered.ids).toHaveLength(dataset.expected_list_counts.high_ui.all);
});

test('UI-08 preserves desktop split and mobile detail navigation', async ({
  page,
}) => {
  const screenshotDir = path.join(EVIDENCE_DIR, 'UI-08');
  mkdirSync(screenshotDir, { recursive: true });
  await page.setViewportSize({ width: 1024, height: 900 });
  await openDrawer(page, 'low');
  await clickRow(page, manifest.low_ids.active);
  const listRegion = sessionRow(page, manifest.low_ids.active).locator('xpath=ancestor::div[@data-trigger-group]/parent::div');
  await expect(listRegion).toHaveCSS('width', '272px');
  await expect(page.getByTestId('session-detail-content')).toBeVisible();
  await page.screenshot({
    path: path.join(
      screenshotDir,
      `${ENGINE}-${PHASE}-desktop-${randomUUID()}.png`,
    ),
  });
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(listRegion).toBeHidden();
  await expect(
    page.getByRole('button', { name: 'Back to sessions' }),
  ).toBeVisible();
  await page.screenshot({
    path: path.join(
      screenshotDir,
      `${ENGINE}-${PHASE}-mobile-${randomUUID()}.png`,
    ),
  });
  await page.getByRole('button', { name: 'Back to sessions' }).click();
  await expect(listRegion).toBeVisible();
});

test('UI-09 renders pending and final turn timelines from actual detail JSON', async ({
  page,
}) => {
  const detailTimelineSchema = z
    .object({
      turns: z.array(
        z
          .object({
            pending: z.boolean(),
            followed_up: z.boolean().nullable(),
          })
          .passthrough(),
      ),
    })
    .passthrough();
  await page.setViewportSize({ width: 390, height: 844 });
  await openDrawer(page, 'low');
  const active = await clickRow(page, manifest.low_ids.active);
  expect(active.status()).toBe(200);
  const activeBody = detailTimelineSchema.parse(await active.json());
  const pendingTurns = activeBody.turns.filter((turn) => turn.pending);
  expect(pendingTurns.length).toBeGreaterThan(0);
  const rail = page.getByTestId('session-detail-time-rail');
  await expect(rail).toBeVisible();
  await expect(rail.getByRole('button', { name: /Follow-up Pending$/ })).toHaveCount(pendingTurns.length);
  await page.getByRole('button', { name: 'Back to sessions' }).click();
  const terminal = await clickRow(page, manifest.low_ids.terminal);
  expect(terminal.status()).toBe(200);
  const terminalBody = detailTimelineSchema.parse(await terminal.json());
  expect(terminalBody.turns).toHaveLength(1);
  const finalTurn = terminalBody.turns[0]!;
  expect(finalTurn.pending).toBe(false);
  const label = finalTurn.followed_up === null ? 'Unknown' : finalTurn.followed_up ? 'Observed' : 'None';
  await expect(rail.getByRole('button', { name: new RegExp(`Follow-up ${label}$`) })).toHaveCount(1);
  await expect(rail.getByRole('button', { name: /Follow-up Pending$/ })).toHaveCount(0);
  expect(sha256Json(activeBody)).not.toBe(sha256Json(terminalBody));
});

test('UI-10 preserves selected session and encoded bare decision detail evidence', async ({
  page,
}) => {
  await openDrawer(page, 'low');
  const active = await clickRow(page, manifest.low_ids.active);
  expect(active.status()).toBe(200);
  const detail = page.getByTestId('session-detail-content');
  await expect(detail.getByTitle(manifest.low_ids.active, { exact: true })).toBeVisible();
  expect(await active.json()).toMatchObject({
    id: manifest.low_ids.active,
    config_snapshot: { max_renewals: expect.any(Number), snapshot_bytes: expect.any(Number) },
    raw_record: { session_key_hash: manifest.low_ids.active, principal_id: manifest.principals.low },
  });
  // Non-error bare decisions are omitted by the visible-session filter.
  await expect(sessionRow(page, manifest.low_ids.decision)).toHaveCount(0);
  const decisionId = manifest.low_ids.decision;
  const decisionPath = `/admin/v1/principals/${manifest.principals.low}/cache-keepalive/detail?id=${encodeURIComponent(decisionId)}`;
  const decision = await directRequest('UI-10', 'GET', decisionPath);
  expect(decision.status).toBe(200);
  expect(decision.body).toMatchObject({
    id: decisionId,
    state: 'not_tracked',
    raw_record: { status: 'not_tracked', principal_id: manifest.principals.low },
  });
});

test('UI-11 pauses hidden polls and preserves independent resume behavior', async ({
  page,
}) => {
  await openDrawer(page, 'low');
  await clickRow(page, manifest.low_ids.active);
  const foregroundBefore = await networkCount(page, 2 * POLL_MS + 1_000);
  expect(foregroundBefore).toBeGreaterThanOrEqual(3);
  await setDocumentVisibility(page, 'hidden');
  const inFlightAfterHide = await networkCount(page, 1_000);
  const hidden = await networkCount(
    page,
    Math.max(0, UI_VISIBILITY_MS - 1_000),
  );
  expect(hidden).toBe(0);
  const resumed: string[] = [];
  const listener = (response: Response) => {
    const kind = keepaliveKind(new URL(response.url()));
    if (kind) resumed.push(kind);
  };
  page.on('response', listener);
  await setDocumentVisibility(page, 'visible');
  await expect
    .poll(() => resumed.filter((kind) => kind === 'list').length, {
      timeout: POLL_TIMEOUT_MS,
    })
    .toBeGreaterThan(0);
  await expect
    .poll(() => resumed.filter((kind) => kind === 'detail').length, {
      timeout: POLL_TIMEOUT_MS,
    })
    .toBeGreaterThan(0);
  // The drawer owns the active list/detail polls; its overview replaces card polls until close.
  expect(resumed).not.toContain('summary');
  const rowIdsSha = sha256Json(await visibleIds(page));
  const summary = pollResponse(page, (response) =>
    summaryResponseMatches(response, manifest.principals.low),
  );
  await drawer(page).getByRole('button', { name: 'Close', exact: true }).click();
  expect((await summary).status()).toBe(200);
  expect(resumed).toContain('summary');
  page.off('response', listener);
  appendImmutableJsonl(RAW_JSONL, {
    case_id: 'UI-11',
    run_id: randomUUID(),
    phase: PHASE,
    engine: ENGINE,
    sample: null,
    cache_state: 'browser_visibility',
    started_at_utc: iso(Date.now() - UI_VISIBILITY_MS),
    ended_at_utc: iso(),
    runtime_profile: dataset.runtime_profile,
    request: {
      method: 'VISIBILITY_OBSERVATION',
      exact_url_or_redacted_sha256: page.url(),
      cursor_in_sha256: null,
    },
    response: {
      http_status: null,
      canonical_body_sha256: sha256Json(resumed),
      body_bytes: null,
      cursor_out_sha256: null,
      ttfb_ms: null,
      wall_ms: UI_VISIBILITY_MS,
    },
    ui: {
      observed_at_utc: iso(),
      in_flight_after_hide: inFlightAfterHide,
      hidden_request_count: hidden,
      resumed_query_kinds: resumed,
      visible_row_ids_sha256: rowIdsSha,
      screenshot_path: null,
    },
    backend: {
      sql_calls: null,
      sql_time_ms: null,
      pool_wait_ms: null,
      plan_artifact: null,
    },
  });
});

test('UI-12 isolates card, list, and detail state across two principals', async ({
  page,
}) => {
  const high = KeepaliveListBodySchema.parse(await (await openDrawer(page, 'high_ui')).json());
  const p1Ids = groupedIds(high.groups, high.rows);
  expect(p1Ids.length).toBeGreaterThan(0);
  await expect.poll(() => visibleIds(page)).toEqual(p1Ids);
  await drawer(page).getByRole('button', { name: 'Close', exact: true }).click();
  const low = KeepaliveListBodySchema.parse(await (await openDrawer(page, 'low')).json());
  const p2Ids = groupedIds(low.groups, low.rows);
  expect(p2Ids.length).toBeGreaterThan(0);
  await expect.poll(() => visibleIds(page)).toEqual(p2Ids);
  expect(p2Ids.some((id) => p1Ids.includes(id))).toBe(false);
  await clickRow(page, manifest.low_ids.active);
  const p2Detail = page.getByTestId('session-detail-content');
  await expect(p2Detail.getByTitle(manifest.low_ids.active, { exact: true })).toBeVisible();
  for (const id of p1Ids.slice(0, 10))
    await expect(p2Detail.getByTitle(id, { exact: true })).toHaveCount(0);
  const p2IdsBeforePolling = await visibleIds(page);
  const p2PollRequests = await networkCount(page, 2 * POLL_MS + 1_000);
  expect(p2PollRequests).toBeGreaterThanOrEqual(3);
  expect(await visibleIds(page)).toEqual(p2IdsBeforePolling);
});

test('PERF-04 rapid horizon switching keeps actual responses and final query-key state', async ({
  page,
  context,
}) => {
  const cdp = await context.newCDPSession(page);
  await cdp.send('Network.enable');
  await cdp.send('Network.emulateNetworkConditions', {
    offline: false,
    latency: 250,
    downloadThroughput: -1,
    uploadThroughput: -1,
    connectionType: 'wifi',
  });
  const lifecycle: Array<{ url: string; status: number; at: string }> = [];
  const listener = (response: Response) => {
    if (keepaliveKind(new URL(response.url())) === 'list')
      lifecycle.push({
        url: evidenceUrl(response.url()).display,
        status: response.status(),
        at: iso(),
      });
  };
  page.on('response', listener);
  await openDrawer(page);
  const finalResponse = page.waitForResponse((response) =>
    listResponseMatches(response, manifest.principals.high_ui, 'all'),
  );
  const burst = await page.evaluate(async () => {
    const labels = ['7d', '24h', '7d', '24h', 'All time'];
    const radios = Array.from(document.querySelectorAll<HTMLElement>(
      '[role="radiogroup"][aria-label="Time range"] [role="radio"]',
    ));
    const selected: string[] = [];
    const started = performance.now();
    for (const label of labels) {
      const radio = radios.find((item) => item.textContent?.trim() === label);
      if (!radio) throw new Error(`Missing horizon ${label}`);
      radio.click();
      const { promise, resolve } = Promise.withResolvers<void>();
      setTimeout(resolve, 0);
      await promise;
      if (radio.getAttribute('aria-checked') === 'true') selected.push(label);
    }
    return { elapsed: performance.now() - started, selected };
  });
  expect(burst.elapsed).toBeLessThan(100);
  expect(burst.selected).toEqual(['7d', '24h', '7d', '24h', 'All time']);
  await expect(horizonRadio(page, 'All time')).toBeChecked();
  expect((await finalResponse).status()).toBe(200);
  await expect
    .poll(() => new Set(lifecycle.map((entry) => entry.url)).size)
    .toBe(CURSOR_HORIZONS.length);
  const direct = await directRequest(
    'PERF-04',
    'GET',
    `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive?horizon=all&status=visible`,
  );
  expect(direct.status).toBe(200);
  const body = KeepaliveListBodySchema.parse(direct.body);
  await expect.poll(() => visibleIds(page)).toEqual(groupedIds(body.groups, body.rows));
  page.off('response', listener);
  await cdp.send('Network.emulateNetworkConditions', {
    offline: false,
    latency: 0,
    downloadThroughput: -1,
    uploadThroughput: -1,
    connectionType: 'wifi',
  });
  appendImmutableJsonl(RAW_JSONL, {
    case_id: 'PERF-04',
    run_id: randomUUID(),
    phase: PHASE,
    engine: ENGINE,
    sample: null,
    cache_state: 'browser_network_shaped',
    runtime_profile: dataset.runtime_profile,
    started_at_utc: lifecycle[0]?.at ?? iso(),
    ended_at_utc: iso(),
    request: {
      method: 'NETWORK_LIFECYCLE',
      exact_url_or_redacted_sha256: page.url(),
      cursor_in_sha256: null,
    },
    response: {
      http_status: null,
      canonical_body_sha256: sha256Json(lifecycle),
      body_bytes: null,
      cursor_out_sha256: null,
      ttfb_ms: null,
      wall_ms: burst.elapsed,
    },
    ui: {
      observed_at_utc: iso(),
      visible_row_ids_sha256: sha256Json(await visibleIds(page)),
      screenshot_path: null,
      final_horizon: 'all',
      selected_horizons: burst.selected,
    },
    backend: {
      sql_calls: null,
      sql_time_ms: null,
      pool_wait_ms: null,
      plan_artifact: null,
    },
  });
});

test('PERF-05 records frontend render work separately from actual API timing', async ({
  page,
}) => {
  await page.addInitScript(() => {
    const longTasks: Array<{ start: number; duration: number }> = [];
    const observer = new PerformanceObserver((entries) => {
      for (const entry of entries.getEntries()) {
        longTasks.push({ start: entry.startTime, duration: entry.duration });
      }
    });
    try {
      observer.observe({ type: 'longtask', buffered: true });
    } catch {
      // Chromium builds without Long Tasks support leave this evidence empty.
    }
    Object.assign(window, { __keepaliveLongTasks: longTasks });
  });
  await openDrawer(page);
  await selectHorizon(page, 'all');
  const secondPage = page.waitForResponse((response) => {
    const url = new URL(response.url());
    return (
      listResponseMatches(
        response,
        manifest.principals.high_ui,
        'all',
      ) && url.searchParams.has('cursor')
    );
  });
  await drawer(page)
    .getByRole('button', { name: 'Load more sessions', exact: true })
    .click();
  await secondPage;
  await expect.poll(() => visibleIds(page).then((ids) => ids.length)).toBe(100);
  const before = {
    ids: await visibleIds(page),
    nodes: await drawer(page).locator('*').count(),
  };
  const started = Date.now();
  const paintStarted = performance.now();
  applyMutation('PERF-05', 'reorder');
  const response = await pollResponse(page, (item) =>
    listResponseMatches(item, manifest.principals.high_ui, 'all'),
  );
  const after = {
    ids: await visibleIds(page),
    nodes: await drawer(page).locator('*').count(),
  };
  const longTasks = await page.evaluate(() => {
    const instrumentedWindow = window as typeof window & {
      __keepaliveLongTasks: unknown[];
    };
    return instrumentedWindow.__keepaliveLongTasks;
  });
  expect(response.status()).toBe(200);
  expect(after.ids.length).toBe(before.ids.length);
  appendImmutableJsonl(RAW_JSONL, {
    case_id: 'PERF-05',
    run_id: randomUUID(),
    phase: PHASE,
    engine: ENGINE,
    sample: null,
    cache_state: 'browser_render',
    runtime_profile: dataset.runtime_profile,
    started_at_utc: iso(started),
    ended_at_utc: iso(),
    request: {
      method: 'RENDER_OBSERVATION',
      exact_url_or_redacted_sha256: page.url(),
      cursor_in_sha256: null,
    },
    response: {
      http_status: response.status(),
      canonical_body_sha256: sha256Json(await response.json()),
      body_bytes: null,
      cursor_out_sha256: null,
      ttfb_ms: null,
      wall_ms: null,
    },
    ui: {
      observed_at_utc: iso(),
      first_paint_ms: null,
      stable_paint_ms: performance.now() - paintStarted,
      visible_row_ids_sha256: sha256Json(after.ids),
      screenshot_path: null,
      before_nodes: before.nodes,
      after_nodes: after.nodes,
      long_tasks: longTasks,
    },
    backend: {
      sql_calls: null,
      sql_time_ms: null,
      pool_wait_ms: null,
      plan_artifact: null,
    },
  });
});

test('PERF-06 records relative foreground-hidden-foreground network and heap samples', async ({
  page,
  context,
}) => {
  await openDrawer(page, 'low');
  await clickRow(page, manifest.low_ids.active);
  const cdp = await context.newCDPSession(page);
  await cdp.send('Performance.enable');
  const heapSamples: Array<{
    at: string;
    bytes: number | null;
    visibility: string;
  }> = [];
  const sampleHeap = async (visibility: string) => {
    const metrics = await cdp.send('Performance.getMetrics');
    const heap =
      metrics.metrics.find((metric) => metric.name === 'JSHeapUsedSize')
        ?.value ?? null;
    heapSamples.push({ at: iso(), bytes: heap, visibility });
  };
  const observationStarted = Date.now();
  const foregroundBefore = await networkCount(page, 30_000);
  await sampleHeap('visible-before');
  await setDocumentVisibility(page, 'hidden');
  let hiddenRequests = 0;
  const hiddenListener = (response: Response) => {
    if (keepaliveKind(new URL(response.url()))) hiddenRequests += 1;
  };
  page.on('response', hiddenListener);
  const hiddenStarted = Date.now();
  await page.waitForTimeout(1_000);
  const inFlightAfterHide = hiddenRequests;
  hiddenRequests = 0;
  while (Date.now() - hiddenStarted < PERF_HIDDEN_MS) {
    await page.waitForTimeout(
      Math.min(30_000, PERF_HIDDEN_MS - (Date.now() - hiddenStarted)),
    );
    await sampleHeap('hidden');
  }
  page.off('response', hiddenListener);
  expect(hiddenRequests).toBe(0);
  await setDocumentVisibility(page, 'visible');
  const foregroundAfter = await networkCount(page, 30_000);
  await sampleHeap('visible-after');
  expect(foregroundBefore).toBeGreaterThan(0);
  expect(foregroundAfter).toBeGreaterThan(0);
  appendImmutableJsonl(RAW_JSONL, {
    case_id: 'PERF-06',
    run_id: randomUUID(),
    phase: PHASE,
    engine: ENGINE,
    sample: null,
    cache_state: 'browser_visibility',
    visibility_probe: 'page_script',
    mechanism: 'document_property_override',
    runtime_profile: dataset.runtime_profile,
    started_at_utc: iso(observationStarted),
    ended_at_utc: iso(),
    request: {
      method: 'VISIBILITY_HEAP_OBSERVATION',
      exact_url_or_redacted_sha256: page.url(),
      cursor_in_sha256: null,
    },
    response: {
      http_status: null,
      canonical_body_sha256: sha256Json(heapSamples),
      body_bytes: null,
      cursor_out_sha256: null,
      ttfb_ms: null,
      wall_ms: Date.now() - observationStarted,
    },
    ui: {
      observed_at_utc: iso(),
      visible_row_ids_sha256: sha256Json(await visibleIds(page)),
      screenshot_path: null,
      foreground_before_requests: foregroundBefore,
      in_flight_after_hide: inFlightAfterHide,
      hidden_requests: hiddenRequests,
      foreground_after_requests: foregroundAfter,
      heap_samples: heapSamples,
    },
    backend: {
      sql_calls: null,
      sql_time_ms: null,
      pool_wait_ms: null,
      plan_artifact: null,
    },
  });
});

test('FLOW-01 terminal reactivation appears on the next actual poll', async ({
  page,
}) => {
  await openDrawer(page, 'low');
  await clickRow(page, manifest.low_ids.terminal);
  await expect(page.getByText('At limit', { exact: true }).last()).toBeVisible();
  const before = await directRequest(
    'FLOW-01',
    'GET',
    keepaliveDetailPath(manifest.principals.low, manifest.low_ids.terminal),
  );
  applyMutation('FLOW-01', 'reactivate');
  await pollResponse(page, (response) => {
    const url = new URL(response.url());
    return (
      url.pathname ===
        `/admin/v1/principals/${manifest.principals.low}/cache-keepalive/detail` &&
      url.searchParams.get('id') === manifest.low_ids.terminal
    );
  });
  await expect(
    page.getByText('Warm', { exact: true }).last(),
  ).toBeVisible();
  const after = await directRequest(
    'FLOW-01',
    'GET',
    keepaliveDetailPath(manifest.principals.low, manifest.low_ids.terminal),
  );
  const beforeDetail = DetailTransitionBodySchema.parse(before.body);
  const afterDetail = DetailTransitionBodySchema.parse(after.body);
  expect(afterDetail.generation).toBe(beforeDetail.generation + 1);
  expect(afterDetail.attempts).toBe(0);
});

test('FLOW-02 late turn removes the decision and converges to one session representation', async ({
  page,
}) => {
  await openDrawer(page, 'low');
  await expect(sessionRow(page, manifest.low_ids.transition_decision)).toHaveCount(0);
  await expect(sessionRow(page, manifest.low_ids.transition_session)).toHaveCount(0);
  const before = await directRequest(
    'FLOW-02',
    'GET',
    keepaliveDetailPath(
      manifest.principals.low,
      manifest.low_ids.transition_decision,
    ),
  );
  expect(before.status).toBe(200);
  applyMutation('FLOW-02', 'late-turn');
  await pollResponse(page, (response) =>
    listResponseMatches(response, manifest.principals.low, '24h'),
  );
  await expect(sessionRow(page, manifest.low_ids.transition_decision)).toHaveCount(0);
  await expect(sessionRow(page, manifest.low_ids.transition_session)).toHaveCount(1);
  const hidden = await directRequest(
    'FLOW-02',
    'GET',
    keepaliveDetailPath(
      manifest.principals.low,
      manifest.low_ids.transition_decision,
    ),
  );
  expect(hidden.status).toBe(404);
});

test('FLOW-03 isolated cleanup removes the retained session from summary, list, and detail', async ({
  page,
}) => {
  await openDrawer(page, 'low');
  await expect(sessionRow(page, manifest.low_ids.cleanup)).toBeVisible();
  applyMutation('FLOW-03', 'cleanup');
  await pollResponse(page, (response) =>
    listResponseMatches(response, manifest.principals.low, '24h'),
  );
  await expect(sessionRow(page, manifest.low_ids.cleanup)).toHaveCount(0);
  const detail = await directRequest(
    'FLOW-03',
    'GET',
    keepaliveDetailPath(manifest.principals.low, manifest.low_ids.cleanup),
  );
  expect(detail.status).toBe(404);
});

test('FLOW-07 delayed P1 completion never paints into the P2 route', async ({
  page,
  context,
}) => {
  const cdp = await context.newCDPSession(page);
  await cdp.send('Network.enable');
  await cdp.send('Network.emulateNetworkConditions', {
    offline: false,
    latency: 500,
    downloadThroughput: -1,
    uploadThroughput: -1,
    connectionType: 'wifi',
  });
  await openPrincipal(page, 'low');
  const p1Request = page.waitForRequest((request) => {
    const url = new URL(request.url());
    return (
      request.method() === 'GET' &&
      url.pathname ===
        `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive` &&
      url.searchParams.get('limit') === '0'
    );
  });
  const p1Response = page.waitForResponse((response) =>
    summaryResponseMatches(response, manifest.principals.high_ui),
  );
  await page.getByRole('button', { name: new RegExp(manifest.principal_names.high_ui) }).click();
  await p1Request;
  await page
    .getByRole('button', {
      name: new RegExp(manifest.principal_names.low),
    })
    .click();
  expect((await p1Response).status()).toBe(200);
  await expect(
    page.getByRole('heading', { name: manifest.principal_names.low }),
  ).toBeVisible();
  await expect(
    page.getByRole('heading', { name: manifest.principal_names.high_ui }),
  ).toHaveCount(0);
  await cdp.send('Network.emulateNetworkConditions', {
    offline: false,
    latency: 0,
    downloadThroughput: -1,
    uploadThroughput: -1,
    connectionType: 'wifi',
  });
});

test('FLOW-08 records the actual-stack manifest and browser/API evidence boundary', async ({
  page,
}) => {
  await openDrawer(page, 'high_ui');
  const direct = await directRequest(
    'FLOW-08',
    'GET',
    `/admin/v1/principals/${manifest.principals.high_ui}/cache-keepalive?horizon=24h&status=visible`,
  );
  expect(direct.status).toBe(200);
  const body = KeepaliveListBodySchema.parse(direct.body);
  await expect.poll(() => visibleIds(page)).toEqual(groupedIds(body.groups, body.rows));
  // Functional evidence only: the render, network, and heap cases do not probe the SDK.
  const sdk = uiSdkFor(page);
  const sdkCounts = (await sdk.available()) ? await sdk.observe() : null;
  if (sdkCounts) {
    expect(sdkCounts.dialog).toBeGreaterThanOrEqual(1);
    await expect.poll(() => sdk.read({ component: 'dialog', label: 'Cache keepalive sessions' })).toMatchObject([
      { component: 'dialog', open: true },
    ]);
    await expect.poll(() => sdk.read({
      component: 'radio',
      label: 'Time range',
      selectedLabel: '24h',
    })).toMatchObject([{ actions: expect.arrayContaining(['setValue']) }]);
  }
  const record = {
    recorded_at_utc: iso(),
    phase: PHASE,
    engine: ENGINE,
    backend_origin: BACKEND_URL,
    web_origin: WEB_URL,
    fixture_sha256: dataset.fixture_sha256,
    fixture_counts: dataset.fixture_counts,
    clock: dataset.clock,
    expected_list_counts: dataset.expected_list_counts,
    sdk_counts: sdkCounts,
    raw_jsonl_sha256_at_record_time: sha256(readFileSync(RAW_JSONL)),
    note: 'Browser used the Vite application and actual cc-lb API; no page.route or synthetic API response is installed.',
  };
  const output = path.join(
    EVIDENCE_DIR,
    `actual-stack-${ENGINE}-${PHASE}-${randomUUID()}.json`,
  );
  writeFileSync(output, `${canonical(record)}\n`, { mode: 0o600, flag: 'wx' });
});
