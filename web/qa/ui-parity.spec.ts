import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import {
  type Browser,
  expect,
  type Locator,
  type Page,
  test,
  type TestInfo,
} from '@playwright/test';
import { uiSdkFor } from './ui-sdk-browser';

const widths = [390, 768, 1024, 1440];
const themes = ['dark', 'light'] as const;
type Theme = (typeof themes)[number];

type RouteCase = {
  path: string;
  heading: string;
  ready: (main: Locator) => Locator;
  requestHistory?: boolean;
  desktopDetail?: 'upstream-detail-pane' | 'principal-detail-pane';
};

const latestRequests = (main: Locator) =>
  main.getByRole('heading', { name: 'Latest requests', exact: true });

const readyFor =
  (role: 'button' | 'heading' | 'tab' | 'radiogroup', name: string | RegExp) =>
  (main: Locator) =>
    main.getByRole(role, { name, exact: true }).first();

const overview: RouteCase = {
  path: '/',
  heading: 'Overview',
  ready: latestRequests,
  requestHistory: true,
};

const providers = [
  ['anthropic', 'Anthropic'],
  ['openai', 'OpenAI'],
  ['gemini', 'Gemini'],
  ['xai', 'xAI (Grok)'],
  ['muse', 'Muse (Meta)'],
] as const;

const routes: RouteCase[] = [
  overview,
  ...providers.map(([provider, heading]) => ({
    path: `/providers/${provider}`,
    heading,
    ready: latestRequests,
    requestHistory: true,
  })),
  {
    path: '/upstreams',
    heading: 'Upstreams',
    ready: readyFor('button', 'Add upstream'),
    desktopDetail: 'upstream-detail-pane',
  },
  {
    path: '/principals',
    heading: 'Principals',
    ready: readyFor('button', 'New'),
    desktopDetail: 'principal-detail-pane',
  },
  { path: '/connect', heading: 'Connect', ready: readyFor('heading', 'Provider endpoints & headers') },
  { path: '/federation', heading: 'Federation', ready: readyFor('tab', /^Configuration\b/) },
  {
    path: '/logs',
    heading: 'Logs',
    ready: readyFor('button', 'Live tail logs'),
    requestHistory: true,
  },
  { path: '/audit', heading: 'Audit', ready: readyFor('radiogroup', 'Action type') },
  { path: '/plugins', heading: 'Plugins', ready: readyFor('tab', /^Default chains\b/) },
  { path: '/access', heading: 'Access', ready: readyFor('tab', /^People\b/) },
  { path: '/settings', heading: 'Settings', ready: readyFor('heading', 'Configuration') },
];

type PngImage = { width: number; height: number; data: Buffer };

// Use the PNG codec bundled with the pinned Playwright browser runner.
const testRequire = createRequire(import.meta.resolve('@playwright/test'));
const playwrightRequire = createRequire(testRequire.resolve('playwright'));
const { PNG } = playwrightRequire('playwright-core/lib/utilsBundle') as {
  PNG: { sync: { read: (png: Buffer) => PngImage; write: (image: PngImage) => Buffer } };
};

type FiniteRead = { status: number; contentType: string; body: Buffer };
type PairedReads =
  | { kind: 'capture'; responses: Map<string, Promise<FiniteRead>> }
  | { kind: 'replay'; responses: ReadonlyMap<string, Promise<FiniteRead>> };
type ApiRequests = { finite: Set<string>; streams: Set<string> };
type ReadState = { pending: number; started: number; generation: number };
type CaptureApi = {
  requests: ApiRequests;
  replayMisses: Set<string>;
  state: () => ReadState;
  waitForReads: (exceptInventory?: boolean) => Promise<void>;
  waitForStream: (provider?: string) => Promise<void>;
};
type OverviewStartup = {
  inventory: PromiseWithResolvers<void>;
  summary: PromiseWithResolvers<void>;
  scope?: PromiseWithResolvers<void>;
};

function stageOverview(): OverviewStartup {
  return {
    inventory: Promise.withResolvers<void>(),
    summary: Promise.withResolvers<void>(),
  };
}

const errorHeading = /^(?:Admin (?:token required|access disabled)|Saved admin token was rejected|Unable to verify admin session|External authentication required|Permission required|Something went wrong|Page not found|Internal server error|Couldn't load.*|Could not load.*|Failed to load.*)$/i;
const streamPath = '/admin/v1/events/stream';
const streamGuard = 'x-cc-lb-parity-no-redirect';
const screenshotOptions = {
  fullPage: true,
  animations: 'disabled',
  caret: 'hide',
  scale: 'css',
} as const;
const recordCommand =
  'UI_PARITY_MODE=record bun run e2e --config qa/ui-parity.config.ts --update-snapshots=all';

function localOrigin(name: string) {
  let url: URL;
  try {
    url = new URL(process.env[name] ?? '');
  } catch {
    throw new Error(`${name} must be an HTTP(S) loopback origin.`);
  }
  if (
    !['http:', 'https:'].includes(url.protocol) ||
    !['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname) ||
    url.username ||
    url.password ||
    url.pathname !== '/' ||
    url.search ||
    url.hash
  ) {
    throw new Error(
      `${name} must be an HTTP(S) loopback origin with no credentials, path, query or fragment.`,
    );
  }
  return url.origin;
}

async function captureBuild(
  browser: Browser,
  origin: string,
  documentOrigin: string,
  token: string,
  now: Date,
  width: number,
  theme: Theme,
  paired: PairedReads | undefined,
  startup: OverviewStartup | undefined,
  check: (page: Page, api: CaptureApi) => Promise<void>,
) {
  const context = await browser.newContext({
    viewport: { width, height: 900 },
    deviceScaleFactor: 1,
    colorScheme: theme,
    reducedMotion: 'reduce',
    locale: 'en-US',
    timezoneId: 'UTC',
    serviceWorkers: 'block',
  });
  try {
    let reads = 0;
    let readsStarted = 0;
    let readGeneration = 0;
    let gatedReads = 0;
    const streamProviders = new Set<string | null>();
    let sessionAccepted = false;
    const failures = new Set<string>();
    const requests: ApiRequests = { finite: new Set(), streams: new Set() };
    const replayMisses = new Set<string>();
    await context.addInitScript(
      ({ origin, theme, streamPath, streamGuard }) => {
        if (location.origin !== origin) return;
        localStorage.setItem('cclb.theme', theme);
        // Keep the real stream without forwarding credentials on redirects.
        window.fetch = new Proxy(window.fetch, {
          apply(fetch, _receiver, [input, init]: [RequestInfo | URL, RequestInit?]) {
            const url = new URL(
              input instanceof Request ? input.url : input.toString(),
              location.href,
            );
            if (url.origin !== origin || url.pathname !== streamPath) {
              return fetch.call(window, input, init);
            }
            const headers = new Headers(
              init?.headers ?? (input instanceof Request ? input.headers : undefined),
            );
            headers.set(streamGuard, '1');
            return fetch.call(window, input, { ...init, headers, redirect: 'error' });
          },
        });
      },
      { origin: documentOrigin, theme, streamPath, streamGuard },
    );

    await context.routeWebSocket('**/*', async (socket) => {
      failures.add('Unexpected WebSocket on the read-only parity surface.');
      await socket.close();
    });
    await context.route('**/*', async (route) => {
      const request = route.request();
      const url = new URL(request.url());
      const method = request.method();
      if (url.origin !== documentOrigin || (method !== 'GET' && method !== 'HEAD')) {
        failures.add('Blocked an off-origin or non-read-only browser request.');
        await route.abort();
        return;
      }
      const adminRead = url.pathname.startsWith('/admin/v1/');
      const isStream = url.pathname === streamPath;
      const finiteRead = adminRead && !isStream;
      // Full paths and query values are compared in memory, never in reports.
      const key = `${method} ${url.pathname}${url.search}`;
      if (finiteRead) {
        // A paired poll still has to succeed, but it reuses the same visual input.
        if (!paired || !requests.finite.has(key)) readGeneration += 1;
        requests.finite.add(key);
        reads += 1;
        readsStarted += 1;
      }
      try {
        const headers = await request.allHeaders();
        const guardedStream = headers[streamGuard] === '1';
        delete headers[streamGuard];
        delete headers.authorization;
        delete headers['proxy-authorization'];
        if (adminRead) headers.authorization = `Bearer ${token}`;
        let destination: string | undefined;
        if (documentOrigin !== origin) {
          const target = new URL(origin);
          target.pathname = url.pathname;
          target.search = url.search;
          destination = target.href;
          delete headers.host;
        }
        if (isStream) {
          if (method === 'GET' && guardedStream && request.resourceType() === 'fetch') {
            requests.streams.add(key);
            streamProviders.add(url.searchParams.get('providers'));
            await route.continue({ headers, url: destination });
          } else {
            failures.add('Blocked an event stream without browser redirect protection.');
            await route.abort();
          }
          return;
        }

        const response = await route.fetch({
          url: destination,
          headers,
          maxRedirects: 0,
          timeout: 15_000,
        });
        try {
          const status = response.status();
          if (status >= 300 && status < 400 && status !== 304) {
            failures.add('Blocked an HTTP redirect from the packaged app or admin API.');
            await route.abort();
            return;
          }
          if (status >= 500 || (adminRead && !response.ok())) {
            failures.add(`The packaged app or admin API returned HTTP ${status}.`);
          }
          if (url.pathname === '/admin/v1/auth/session' && response.ok()) {
            sessionAccepted = true;
          }

          const successfulRead = finiteRead && method === 'GET' && response.ok();
          let replacement: { headers: Record<string, string>; body: Buffer } | undefined;
          if (paired && successfulRead) {
            const responseHeaders = response.headers();
            const contentType = responseHeaders['content-type'] ?? '';
            let fixture = paired.responses.get(key);
            if (!fixture && paired.kind === 'capture') {
              fixture = response.body().then((body) => ({ status, contentType, body }));
              paired.responses.set(key, fixture);
            }
            if (!fixture) {
              // Render real effects for diagnostics, but fail parity on a replay miss.
              replayMisses.add(key);
            } else {
              const input = await fixture;
              if (input.status !== status || input.contentType !== contentType) {
                failures.add('A paired admin read changed status or content type.');
              } else {
                // APIResponse.body() is decoded; Playwright must frame the replacement body.
                delete responseHeaders['content-length'];
                delete responseHeaders['content-encoding'];
                delete responseHeaders['transfer-encoding'];
                replacement = { headers: responseHeaders, body: input.body };
              }
            }
          }

          // Gate delivery after response preparation, not before an async body
          // read that could slip across the inventory handoff.
          if (startup && successfulRead) {
            if (url.pathname === '/admin/v1/upstreams') {
              gatedReads += 1;
              await startup.inventory.promise;
              gatedReads -= 1;
            } else {
              if (url.pathname === '/admin/v1/dashboard/summary') await startup.summary.promise;
              if (startup.scope) await startup.scope.promise;
            }
          }
          await route.fulfill({ response, ...replacement });
        } finally {
          await response.dispose();
        }
      } catch {
        // Playwright's original transport error can include injected headers.
        failures.add(isStream
          ? 'Unable to forward the live event stream.'
          : 'A packaged app or admin API request failed in the parity interceptor.');
        await route.abort().catch(() => {});
      } finally {
        if (finiteRead) reads -= 1;
      }
    });
    const page = await context.newPage();
    page.on('pageerror', () => failures.add('The packaged app threw an uncaught browser error.'));
    page.on('response', (response) => {
      if (new URL(response.url()).pathname !== streamPath) return;
      const contentType = response.headers()['content-type']?.split(';')[0];
      if (!response.ok() || contentType !== 'text/event-stream') {
        failures.add('The live event endpoint did not open an HTTP event stream.');
      }
    });
    await page.clock.setFixedTime(now);
    const waitForReads = async (exceptInventory = false) => {
      expect([...failures]).toEqual([]);
      await expect.poll(
        () => exceptInventory ? gatedReads === 1 && reads === gatedReads : reads === 0,
        { message: exceptInventory
          ? 'Only inventory may remain pending in the cold fallback'
          : 'Finite admin reads must settle before capture' },
      ).toBe(true);
      expect([...failures]).toEqual([]);
      expect(sessionAccepted, 'The admin session endpoint must accept the credential').toBe(true);
    };
    const waitForStream = async (provider?: string) => {
      await expect.poll(
        () => provider === undefined ? requests.streams.size > 0 : streamProviders.has(provider),
        { message: 'The history route must request the real event stream for its scope before capture' },
      ).toBe(true);
    };
    const api: CaptureApi = {
      requests, replayMisses, waitForReads, waitForStream,
      state: () => ({ pending: reads, started: readsStarted, generation: readGeneration }),
    };
    await check(page, api);
    await waitForReads();
    return captureState(api);
  } finally {
    startup?.inventory.resolve();
    startup?.summary.resolve();
    startup?.scope?.resolve();
    await context.close();
  }
}

async function loadRoute(page: Page, origin: string, route: RouteCase) {
  const response = await page.goto(`${origin}${route.path}`, { waitUntil: 'load' });
  expect(response?.status(), 'The packaged app must serve the route document').toBe(200);
}

async function expectRouteReady(
  page: Page,
  origin: string,
  route: RouteCase,
  theme: Theme,
  width: number,
) {
  const main = page.getByRole('main');
  await expect(main).toBeVisible();
  const heading = main.locator('h1');
  await expect(heading).toHaveCount(1);
  await expect(heading).toHaveText(route.heading);
  await expect(route.ready(main)).toBeVisible();
  await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
  if (route.requestHistory) {
    // Capture the real tail status, including reconnecting when the seeded history is ready.
    await expect(main.getByRole('row', { name: /^View request / }).first()).toBeVisible();
    await expect(main.getByText('Connecting…', { exact: true })).toHaveCount(0);
  }
  if (route.path === '/logs') {
    await expect(
      main.getByRole('button', { name: 'Live tail logs' }),
    ).toHaveAttribute('aria-pressed', 'true');
  }

  let selectedId: string | null = null;
  if (route.desktopDetail) {
    const list = main.getByRole('list', { name: route.heading, exact: true });
    await expect(list.locator('[data-entity-id]').first()).toBeVisible();
    if (width >= 768) {
      const selected = list.locator('[aria-current="true"][data-entity-id]');
      await expect(selected).toHaveCount(1);
      await expect(main.getByTestId(route.desktopDetail).locator('[data-detail-pane]')).toBeVisible();
      selectedId = await selected.getAttribute('data-entity-id');
      expect(Boolean(selectedId), 'The seeded desktop detail must select a real entity').toBe(true);
    }
  }

  // Assert the entire landing location without printing private query values.
  let landing: string | undefined;
  await expect.poll(() => {
    const url = new URL(page.url());
    const matchesSearch = selectedId === null
      ? !url.search
      : url.searchParams.size === 1 && url.searchParams.get('selectedId') === selectedId;
    if (url.origin !== origin || url.pathname !== route.path || url.hash || !matchesSearch) return false;
    landing = `${url.pathname}${url.search}`;
    return true;
  }, { message: `${route.path} must settle at its expected landing route and selection` }).toBe(true);
  return landing!;
}

async function finishOverviewStartup(
  page: Page,
  entry: RouteCase,
  startup: OverviewStartup,
  api: CaptureApi,
  checkpoint: (label: string) => Promise<void>,
) {
  const main = page.getByRole('main');
  await expect(main.locator('h1')).toHaveText('Overview');
  const trafficSkeletons = main.getByTestId('overview-traffic').locator('.skeleton:visible');
  await expect(trafficSkeletons.first()).toBeVisible();
  startup.summary.resolve();
  await expect(
    main.getByTestId('overview-top-cluster').locator('.skeleton:visible, [aria-busy="true"]:visible'),
  ).toHaveCount(0);
  await api.waitForStream();
  await expect(main.getByRole('row', { name: /^View request / }).first()).toBeVisible();
  await expect(main.getByText('Connecting…', { exact: true })).toHaveCount(0);
  // CDP fulfillment can precede parsed data, observer notifications and the
  // passive effects they mount. Drain those before publishing inventory.
  await api.waitForReads(true);
  await expect.poll(async () => {
    const { pending, started } = api.state();
    if (pending !== 1) return false;
    await page.evaluate(() => {
      const { promise, resolve } = Promise.withResolvers<void>();
      requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(resolve, 0)));
      return promise;
    });
    const after = api.state();
    return after.pending === 1 && after.started === started;
  }, { message: 'Cold fallback effects must settle before inventory is released' }).toBe(true);
  await checkpoint('cold fallback');
  // While inventory notifications mount the provider, do not let a polling
  // response rerender the outgoing tree against the newly populated cache.
  // Requests still go to the server and are counted in every parity check.
  const scope = Promise.withResolvers<void>();
  startup.scope = scope;
  startup.inventory.resolve();
  if (entry === overview) {
    await expect(main.getByTestId('multi-provider-overview')).toBeVisible();
  } else {
    await expect(main.locator('h1')).toHaveText(entry.heading);
  }
  delete startup.scope;
  scope.resolve();
}

function samePixels(left: PngImage, right: PngImage) {
  return left.width === right.width && left.height === right.height && left.data.equals(right.data);
}

type CaptureFrame = {
  image: Buffer;
  before: ReadState;
  after: ReadState;
  codeChanged?: boolean;
  codeBlocks?: number;
};

async function attachImages(info: TestInfo, stem: string, images: Record<string, Buffer>) {
  await Promise.all(Object.entries(images).map(async ([label, image]) => {
    const artifact = info.outputPath(`${stem}-${label}.png`);
    writeFileSync(artifact, image);
    await info.attach(`${stem} ${label}`, { path: artifact, contentType: 'image/png' });
  }));
}

async function attachJson(info: TestInfo, name: string, value: unknown) {
  await info.attach(name, {
    body: JSON.stringify(value, null, 2),
    contentType: 'application/json',
  });
}

async function stableScreenshot(
  page: Page,
  api: CaptureApi,
  info: TestInfo,
  label: string,
  inspectCode: boolean,
  reference?: Buffer,
) {
  let previous: CaptureFrame | undefined;
  let current: CaptureFrame | undefined;
  let previousCode: string[] | undefined;
  const observations = { captures: 0, readsChanged: 0, pixelsChanged: 0, codeChanged: 0 };
  const settled = ({ before, after }: CaptureFrame) =>
    before.pending === 0 && after.pending === 0 && before.generation === after.generation;
  try {
    await api.waitForReads();
    const main = page.getByRole('main');
    await expect(main.locator('.skeleton:visible, [aria-busy="true"]:visible')).toHaveCount(0);
    await expect(page.getByRole('heading', { name: errorHeading })).toHaveCount(0);
    const fonts = await page.evaluate(async () => {
      const faces = await Promise.all([
        document.fonts.load('400 14px "Hanken Grotesk Variable"', 'Admin 123'),
        document.fonts.load('400 14px "Geist Mono Variable"', 'Admin 123'),
      ]);
      await document.fonts.ready;
      return faces.every((matches) => matches.some((face) => face.status === 'loaded'));
    });
    expect(fonts, 'Both packaged fonts must load without fallback').toBe(true);
    await expect.poll(async () => {
      const before = api.state();
      if (before.pending > 0) return false;
      // Give response-driven effects and resize observers a rendering turn.
      const code = await page.evaluate(async (inspectCode) => {
        await document.fonts.ready;
        const { promise, resolve } = Promise.withResolvers<void>();
        requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
        await promise;
        return inspectCode
          ? Array.from(document.querySelectorAll('main pre'), (element) => element.textContent ?? '')
          : undefined;
      }, inspectCode);
      const image = await page.screenshot(screenshotOptions);
      const after = api.state();
      const codeChanged = code && previousCode
        ? code.length !== previousCode.length || code.some((text, i) => text !== previousCode?.[i])
        : undefined;
      previousCode = code;
      previous = current;
      current = { image, before, after, codeChanged, codeBlocks: code?.length };
      observations.captures += 1;
      if (codeChanged) observations.codeChanged += 1;
      if (!settled(current) || (previous && previous.after.generation !== before.generation)) {
        observations.readsChanged += 1;
      }
      if (!previous) return false;
      const equal = image.equals(previous.image) ||
        samePixels(PNG.sync.read(image), PNG.sync.read(previous.image));
      if (!equal) observations.pixelsChanged += 1;
      return equal && settled(previous) && settled(current) &&
        previous.after.generation === before.generation;
    }, { message: 'Two consecutive captures must match after fonts and admin reads settle' }).toBe(true);
    await api.waitForReads();
  } catch (error) {
    const frames = { previous, last: current };
    await attachImages(info, `${label}-unstable`, {
      ...(reference ? { 'settled-baseline': reference } : {}),
      ...(previous ? { 'previous-frame': previous.image } : {}),
      ...(current ? { 'last-frame': current.image } : {}),
    });
    await attachJson(info, `${label} unstable capture`, {
      observations,
      finalReads: api.state(),
      replayMisses: [...api.replayMisses].map(describeApiRequest).sort(),
      frames: Object.fromEntries(Object.entries(frames).map(([name, frame]) => [
        name, frame && {
          before: frame.before, after: frame.after, settled: settled(frame),
          codeChanged: frame.codeChanged, codeBlocks: frame.codeBlocks,
        },
      ])),
    });
    throw error;
  }
  return current!.image;
}

async function showThemeMenu(page: Page) {
  const trigger = page.getByRole('button', { name: /^Theme: (Night|Day)$/ });
  await trigger.click();
  const menu = page.getByRole('menu').filter({ has: page.getByRole('menuitemradio', { name: 'Match system' }) });
  await expect(menu).toBeVisible();
  await expect(trigger).toHaveAttribute('aria-expanded', 'true');
  return trigger;
}

async function showPalette(page: Page) {
  await page.keyboard.press('Control+k');
  const dialog = page.getByRole('dialog', { name: 'Command palette' });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole('combobox')).toBeFocused();
  await expect(
    dialog.getByRole('option', { name: 'Go to Overview', exact: true }),
  ).toBeVisible();
  return dialog;
}

async function expectSdkOpen(page: Page, component: 'menu' | 'dialog', label: string) {
  await expect
    .poll(
      () => uiSdkFor(page).read({ component, label, state: { open: true } }),
      { message: `The candidate SDK must report one open ${label} ${component}` },
    )
    .toHaveLength(1);
}

const maxChangedPixels = 2;

async function comparePixels(expected: Buffer, actual: Buffer, snapshot: string, info: TestInfo) {
  if (expected.equals(actual)) return;
  const baseline = PNG.sync.read(expected);
  const candidate = PNG.sync.read(actual);
  if (samePixels(baseline, candidate)) return;

  const width = Math.max(baseline.width, candidate.width);
  const height = Math.max(baseline.height, candidate.height);
  const data = Buffer.alloc(width * height * 4);
  let changed = 0;
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      const inBaseline = x < baseline.width && y < baseline.height;
      const inCandidate = x < candidate.width && y < candidate.height;
      if (!inBaseline && !inCandidate) continue;
      const before = (y * baseline.width + x) * 4;
      const after = (y * candidate.width + x) * 4;
      const i = (y * width + x) * 4;
      if (!inBaseline || !inCandidate ||
        baseline.data.readUInt32LE(before) !== candidate.data.readUInt32LE(after)) {
        changed += 1;
        data[i] = 255;
        data[i + 2] = 96;
      } else {
        const gray = Math.round(
          (baseline.data[before] + baseline.data[before + 1] + baseline.data[before + 2]) / 6 + 96,
        );
        data[i] = gray;
        data[i + 1] = gray;
        data[i + 2] = gray;
      }
      data[i + 3] = 255;
    }
  }
  await attachImages(info, path.basename(snapshot, '.png'), {
    baseline: expected,
    candidate: actual,
    diff: PNG.sync.write({ width, height, data }),
  });
  const description = `${snapshot}: ${changed} changed pixels (${baseline.width}×${baseline.height} baseline, ${candidate.width}×${candidate.height} candidate)`;
  if (baseline.width === candidate.width && baseline.height === candidate.height && changed <= maxChangedPixels) {
    info.annotations.push({ type: 'accepted pixel difference', description });
    return;
  }
  return description;
}

// Report only recognized contract names. Never echo an unknown segment or query name.
const staticApiPaths = /^\/(audit|status|auth\/session|config\/(editor|history)|dashboard\/(summary|usage)|events\/(recent|detail|delta|histogram|stream)|subscription-quotas\/(latest|series|pool-history|credit-history)|upstreams(\/(catalog|limit-resets))?|principals|federation\/(issuers|rules|identities|signing-keys)|plugins\/(registry|default-chains))$/;
const entityApiPaths = [
  /^\/(upstreams)\/[^/]+(?:\/(oauth\/status|subscription-metadata|usage|workspaces|limit-resets(?:\/history)?|warmup\/attempts))?$/,
  /^\/(principals)\/[^/]+(?:\/(keys|allowed_models|plugin-chain|router-terminal|cache-keepalive(?:\/detail)?))?$/,
  /^\/(plugins\/registry)\/[^/]+(?:\/(references))?$/,
];
const apiQueryNames = {
  bucket_ms: true, bucket_secs: true, by_provider: true, cursor: true,
  event_kind: true, event_kind_set: true, group_by: true, harness: true, harness_session_id: true,
  id: true, issuer_id: true, lane: true, limit: true, max_points_per_series: true,
  missing_identity: true, model: true, offset: true, principal_id: true,
  projection: true, provider: true, providers: true, range: true,
  relative_range_secs: true, request_kind: true, since_cursor: true,
  since_unix_secs: true, slot: true, source: true, status: true, step: true,
  until_event_id: true, until_ts_ms: true, until_unix_secs: true,
  upstream_id: true, upstream_ids: true, window_quantum_secs: true, windows: true,
};

function describeApiRequest(key: string) {
  const [methodOrPath, resource] = key.split(' ', 2);
  const url = new URL(resource ?? methodOrPath, 'http://localhost');
  const relative = url.pathname.slice('/admin/v1'.length);
  let endpoint = '/<redacted>';
  if (staticApiPaths.test(relative)) {
    endpoint = relative;
  } else {
    for (const pattern of entityApiPaths) {
      const match = pattern.exec(relative);
      if (!match) continue;
      endpoint = `/${match[1]}/<id>${match[2] ? `/${match[2]}` : ''}`;
      break;
    }
  }
  const names = [...new Set(
    Array.from(url.searchParams.keys(), (name) => Object.hasOwn(apiQueryNames, name) ? name : '<redacted>'),
  )].sort();
  const dimensions = ['upstream_ids', 'windows'].flatMap((name) => {
    const value = url.searchParams.get(name);
    return value === null ? [] : [`${name} count=${value ? value.split(',').length : 0}`];
  });
  const method = resource ? `${methodOrPath} ` : '';
  const query = names.length ? `?${names.join('&')}` : '';
  const shape = dimensions.length ? ` (${dimensions.join(', ')})` : '';
  return `${method}/admin/v1${endpoint}${query}${shape}`;
}

type CaptureState = {
  requests: ApiRequests;
  replayMisses: Set<string>;
  reads: ReadState;
};

function captureState(api: CaptureApi): CaptureState {
  return {
    requests: { finite: new Set(api.requests.finite), streams: new Set(api.requests.streams) },
    replayMisses: new Set(api.replayMisses),
    reads: api.state(),
  };
}

async function expectSameRequests(
  baseline: CaptureState,
  candidate: CaptureState,
  label: string,
  info: TestInfo,
) {
  // Number distinct keys with the same redacted description so the artifact
  // can correlate a key across builds without showing IDs or query values.
  const aliases = new Map<string, string>();
  const counts = new Map<string, number>();
  const describe = (key: string) => {
    const existing = aliases.get(key);
    if (existing) return existing;
    const description = describeApiRequest(key);
    const count = (counts.get(description) ?? 0) + 1;
    counts.set(description, count);
    const alias = `${description} [${count}]`;
    aliases.set(key, alias);
    return alias;
  };
  const diffs = (['finite', 'streams'] as const).map((kind) => ({
    kind,
    missing: [...baseline.requests[kind]].filter((key) => !candidate.requests[kind].has(key)),
    additional: [...candidate.requests[kind]].filter((key) => !baseline.requests[kind].has(key)),
  }));
  if (diffs.every(({ missing, additional }) => missing.length === 0 && additional.length === 0) &&
      candidate.replayMisses.size === 0) return;

  const describeState = ({ requests, replayMisses, reads }: CaptureState) => ({
    reads,
    finite: [...requests.finite].map(describe).sort(),
    streams: [...requests.streams].map(describe).sort(),
    replayMisses: [...replayMisses].map(describe).sort(),
  });
  await attachJson(info, `${label} request parity`, {
    baseline: describeState(baseline),
    candidate: describeState(candidate),
  });
  for (const { kind, missing, additional } of diffs) {
    expect.soft({
      missing: missing.map(describe).sort(),
      additional: additional.map(describe).sort(),
    }, `${label}: exact ${kind} admin API request sets must match`).toEqual({
      missing: [],
      additional: [],
    });
  }
  expect.soft(
    [...candidate.replayMisses].map(describe).sort(),
    `${label}: every successful candidate GET must have a baseline response`,
  ).toEqual([]);
}

for (const width of widths) {
  for (const theme of themes) {
    test.describe(`${width}px ${theme}`, () => {
      const entries = routes.flatMap((route) => route.path.startsWith('/providers/')
        ? [{ route, warm: false }, { route, warm: true }]
        : [{ route, warm: false }]);
      for (const { route, warm } of entries) {
        test(`${route.path}${warm ? ' via Overview' : ''}`, async ({ browser }, info) => {
          const mode = process.env.UI_PARITY_MODE ?? 'compare';
          if (mode !== 'compare' && mode !== 'record' && mode !== 'paired') {
            throw new Error('UI_PARITY_MODE must be compare, record, or paired.');
          }
          if (info.config.updateSnapshots !== (mode === 'record' ? 'all' : 'none')) {
            throw new Error(`Comparison cannot write snapshots. To record the packaged baseline, run: ${recordCommand}`);
          }
          const baseline = localOrigin('UI_BASE_URL');
          const candidate = mode === 'record' ? undefined : localOrigin('UI_CANDIDATE_URL');
          if (candidate === baseline) throw new Error('UI_BASE_URL and UI_CANDIDATE_URL must use distinct origins.');
          const token = process.env.UI_ADMIN_TOKEN?.trim();
          if (!token) throw new Error('UI_ADMIN_TOKEN is required.');
          const fixtureNow = process.env.UI_FIXTURE_NOW_MS;
          const now = new Date(
            process.env.UI_FIXED_TIME ??
              (fixtureNow === undefined ? '2026-12-20T00:00:00Z' : Number(fixtureNow)),
          );
          if (!Number.isFinite(now.valueOf())) {
            throw new Error('Set a valid UI_FIXED_TIME timestamp or UI_FIXTURE_NOW_MS epoch in milliseconds.');
          }
          const stem = `${route.path === '/' ? 'overview' : route.path.slice(1).replaceAll('/', '-')}-${width}-${theme}${warm ? '-via-overview' : ''}`;
          const provider = route.path.startsWith('/providers/') ? route.path.split('/')[2] : undefined;
          const entry = warm ? overview : route;

          const references = new Map<string, { image: Buffer; state: CaptureState }>();
          const checkpoints = new Map<string, CaptureState>();
          const responses = new Map<string, Promise<FiniteRead>>();
          const pixelDiffs: string[] = [];
          let baselineLanding: string | undefined;
          const run = (origin: string, isCandidate: boolean) => {
            const paired = mode === 'paired'
              ? { kind: isCandidate ? 'replay' as const : 'capture' as const, responses }
              : undefined;
            // Connect embeds the browser's admin origin in its generated prompt.
            // Use one browser origin for both builds while forwarding every read to its real server.
            const documentOrigin = route.path === '/connect'
              ? `${new URL(origin).protocol}//127.0.0.1:65534`
              : origin;
            // The standalone Overview also mounts a fallback feed until
            // inventory arrives. Exercise the same startup order on both builds.
            const startup = provider || entry === overview ? stageOverview() : undefined;
            return captureBuild(browser, origin, documentOrigin, token, now, width, theme, paired, startup, async (page, api) => {
              let landing: string;
              const checkpoint = async (label: string) => {
                if (mode !== 'paired') return;
                if (!isCandidate) {
                  checkpoints.set(label, captureState(api));
                  return;
                }
                const baseline = checkpoints.get(label);
                if (!baseline) throw new Error(`No paired baseline checkpoint for ${label}.`);
                await expectSameRequests(baseline, captureState(api), label, info);
              };
              const screenshot = async (suffix = '') => {
                const label = `${stem}${suffix}`;
                const snapshot = `${label}.png`;
                const reference = references.get(snapshot);
                const actual = await stableScreenshot(
                  page, api, info, `${label}-${isCandidate ? 'candidate' : 'baseline'}`,
                  route.path === '/connect', reference?.image,
                );
                expect(
                  page.url() === `${documentOrigin}${landing}`,
                  'The capture must stay on its ready landing path and query',
                ).toBe(true);
                if (mode === 'paired' && !isCandidate) {
                  references.set(snapshot, { image: actual, state: captureState(api) });
                  return;
                }

                let expected: Buffer;
                if (mode === 'paired') {
                  if (!reference) throw new Error(`No paired baseline capture for ${snapshot}.`);
                  expected = reference.image;
                  await expectSameRequests(reference.state, captureState(api), label, info);
                } else {
                  const snapshotPath = info.snapshotPath(snapshot, { kind: 'screenshot' });
                  if (mode === 'record') {
                    mkdirSync(path.dirname(snapshotPath), { recursive: true });
                    writeFileSync(snapshotPath, actual);
                    return;
                  }
                  if (!existsSync(snapshotPath)) {
                    throw new Error(`Missing ${snapshot}. Record the packaged baseline with: ${recordCommand}`);
                  }
                  expected = readFileSync(snapshotPath);
                }
                const difference = await comparePixels(expected, actual, snapshot, info);
                if (difference) pixelDiffs.push(difference);
              };
              await loadRoute(page, documentOrigin, entry);
              if (startup) await finishOverviewStartup(page, entry, startup, api, checkpoint);
              landing = await expectRouteReady(page, documentOrigin, entry, theme, width);
              if (warm) {
                await api.waitForReads();
                const main = page.getByRole('main');
                await expect(main.locator('.skeleton:visible, [aria-busy="true"]:visible')).toHaveCount(0);
                const providerLink = main.locator(`a[href="${route.path}"]`);
                await expect(providerLink).toBeVisible();
                await checkpoint('ready Overview before provider navigation');
                await providerLink.press('Enter');
                landing = await expectRouteReady(page, documentOrigin, route, theme, width);
              }
              if (isCandidate) {
                expect.soft(
                  landing === baselineLanding,
                  'Baseline and candidate must land on the same path and exact search parameters',
                ).toBe(true);
              } else {
                baselineLanding = landing;
              }
              if (route.requestHistory) await api.waitForStream(provider);
              if (isCandidate) {
                expect(
                  await uiSdkFor(page).available(),
                  'Use the packaged candidate built with VITE_UI_SDK_QA=1.',
                ).toBe(true);
              }
              await screenshot();
              if (route.path !== '/') return;

              const trigger = await showThemeMenu(page);
              const label = theme === 'dark' ? 'Night' : 'Day';
              await expect(page.getByRole('menuitemradio', { name: label, exact: true })).toHaveAttribute('aria-checked', 'true');
              if (isCandidate) await expectSdkOpen(page, 'menu', `Theme: ${label}`);
              await screenshot('-theme-menu');
              await page.keyboard.press('Escape');
              await expect(trigger).toHaveAttribute('aria-expanded', 'false');

              const palette = await showPalette(page);
              if (isCandidate) await expectSdkOpen(page, 'dialog', 'Command palette');
              await screenshot('-command-palette');
              await page.keyboard.press('Escape');
              await expect(palette).toBeHidden();

              if (isCandidate) {
                // Exercise the same menu by SDK after the visual checkpoints,
                // without changing the theme or any request parameters.
                const sdk = uiSdkFor(page);
                const target = { component: 'menu', label: `Theme: ${label}` };
                const [menu] = await sdk.read({ ...target, state: { open: false } });
                expect(menu.actions).toContain('setOpen');
                const { ref } = menu;
                expect(await sdk.act({ target: { ...target, ref }, action: 'setOpen', args: [true] }))
                  .toEqual({ ok: true });
                await expect(trigger).toHaveAttribute('aria-expanded', 'true');
                await expectSdkOpen(page, 'menu', target.label);
                await expect(page.getByRole('menuitemradio', { name: label, exact: true }))
                  .toHaveAttribute('aria-checked', 'true');
                expect(await sdk.act({ target: { ...target, ref }, action: 'setOpen', args: [false] }))
                  .toEqual({ ok: true });
                await expect(trigger).toHaveAttribute('aria-expanded', 'false');
                await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
                const openChanges = (await sdk.changes()).filter((change) =>
                  change.ref === ref && change.component === 'menu' && change.key === 'open');
                expect(openChanges.slice(-3).map(({ source, reason }) => [source, reason])).toEqual([
                  ['keyboard', 'escape-key'],
                  ['agent', 'imperative'],
                  ['agent', 'imperative'],
                ]);
              }
            });
          };

          const baselineState = await test.step('Packaged baseline', () => run(baseline, false));
          if (candidate) {
            const candidateState = await test.step('Packaged candidate', () => run(candidate, true));
            if (mode === 'paired') {
              await expectSameRequests(baselineState, candidateState, `${stem} final`, info);
            }
          }
          expect(pixelDiffs, `Image dimensions must match and at most ${maxChangedPixels} pixels may differ per screenshot`).toEqual([]);
        });
      }
    });
  }
}
