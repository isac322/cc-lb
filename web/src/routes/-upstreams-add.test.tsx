// Adding upstreams through the real page and router: what stays, where focus
// goes and what a refused save says, alike in every way to sign in.
import {
  cleanup,
  createEvent,
  fireEvent,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import {
  Answer,
  type FakeServer,
  fakeServer,
  nowSecs,
  reading,
  renderUpstreams,
  upstreamOf,
} from '../lib/test-utils/upstreamsPage';

beforeEach(() => {
  window.localStorage.clear();
  window.sessionStorage.clear();
  window.scrollTo = vi.fn();
  Element.prototype.scrollIntoView = vi.fn();
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const KEY = 'sk-ant-api03-validKeyBody_0123456789-AbCd';
const CHECKED = {
  verdict: 'ok',
  key_hint: 'sk-…',
  classification: {
    key_class: 'workspace_bound',
    needs_workspace: false,
    workspace: { mode: 'bound', id: 'wrkspc_01' },
    key_type: 'workspace',
  },
  workspaces: { state: 'not_applicable', items: [] },
  capabilities: {
    inference: 'ok',
    workspace_list: 'not_applicable',
    usage_report: 'not_applicable',
    api_key_resolution: 'not_applicable',
  },
  remediation: [],
  checked_at: nowSecs(),
};
const CONFLICT = new Answer(409, {
  error: 'upstream_name_conflict',
  detail: 'an upstream with this name already exists',
});

const openDialog = () => screen.findByRole('dialog', { name: /^Add upstream/ });
const press = async (dialog: HTMLElement, name: string | RegExp) =>
  fireEvent.click(await within(dialog).findByRole('button', { name }));
const field = (dialog: HTMLElement, name: string | RegExp) =>
  within(dialog).findByLabelText<HTMLInputElement>(name);
const type = (input: HTMLElement, value: string) => {
  input.focus();
  fireEvent.change(input, { target: { value } });
};
const enter = (input: HTMLElement) =>
  fireEvent.keyDown(input, { key: 'Enter' });
const paste = (input: HTMLElement, text: string) => {
  input.focus();
  const event = createEvent.paste(input, {
    clipboardData: { getData: () => text },
  });
  fireEvent(input, event);
};
const posted = (server: FakeServer, path: string) =>
  server.requests.filter(
    (request) => request.method === 'POST' && request.path === path,
  );
const described = (input: HTMLElement) =>
  document.getElementById(input.getAttribute('aria-describedby') ?? '')
    ?.textContent;

async function nameAnApiKey() {
  await renderUpstreams('?action=new');
  const dialog = await openDialog();
  await press(dialog, /Anthropic/);
  await press(dialog, /API key/);
  type(await field(dialog, /^API key/), KEY);
  enter(await field(dialog, /^API key/));
  return { dialog, name: await field(dialog, 'Upstream name') };
}

describe('API key', () => {
  test('a key that was not stored is said, and its upstream is shown on Cancel', async () => {
    const made = upstreamOf('anthropic_api_key', 'made');
    const server = fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'other')],
      replies: {
        'POST upstreams/preflight': CHECKED,
        'POST upstreams': () => {
          server.upstreams = [...server.upstreams, made];
          return made;
        },
        'PUT upstreams/id-made/api-key': new Answer(500, {
          error: 'storage_unavailable',
          message: 'database is down',
        }),
      },
    });
    const { dialog, name } = await nameAnApiKey();
    enter(name);

    await within(dialog).findByText(/Upstream created\. Retry installing/);
    expect(within(dialog).getByRole('alert').textContent).toContain(
      'database is down',
    );
    fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(await screen.findByRole('heading', { name: 'made' })).toBeDefined();
  });

  test('a taken name is the error of the name field, which takes focus', async () => {
    fakeServer({
      replies: {
        'POST upstreams/preflight': CHECKED,
        'POST upstreams': CONFLICT,
      },
    });
    const { dialog, name } = await nameAnApiKey();
    await press(dialog, 'Add upstream');
    await waitFor(() => expect(name.getAttribute('aria-invalid')).toBe('true'));
    expect(described(name)).toContain('already exists');
    expect(document.activeElement).toBe(name);
    expect(within(dialog).queryByRole('alert')).toBeNull();
  });

  test('a typed key is asked about after going back to the method', async () => {
    fakeServer();
    await renderUpstreams('?action=new');
    const dialog = await openDialog();
    await press(dialog, /Anthropic/);
    await press(dialog, /API key/);
    type(await field(dialog, /^API key/), KEY);
    await press(dialog, 'Back');
    fireEvent.keyDown(document.activeElement ?? dialog, { key: 'Escape' });
    expect(
      await screen.findByRole('button', { name: 'Keep editing' }),
    ).toBeDefined();
  });
});

describe('the browser Back', () => {
  test('goes one step back, keeps what was typed and asks before closing', async () => {
    fakeServer();
    const { router } = await renderUpstreams('?action=new');
    const dialog = await openDialog();
    // The entry that Back takes follows the opening.
    const back = async () => {
      await waitFor(() =>
        expect(router.history.location.state.overlayEntry).toBeDefined(),
      );
      router.history.back();
    };
    await press(dialog, /Anthropic/);
    await press(dialog, /^API key/);
    type(await field(dialog, /^API key/), KEY);

    await back();
    await press(dialog, /^API key/);
    expect((await field(dialog, /^API key/)).value).toBe(KEY);

    await back();
    await within(dialog).findByRole('button', { name: /Subscription/ });
    await back();
    await within(dialog).findByRole('button', { name: /xAI/ });
    await back();
    await screen.findByRole('button', { name: 'Keep editing' });
    fireEvent.click(screen.getByRole('button', { name: /^Discard/ }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });
});

describe('Google Cloud', () => {
  test('a refused JSON is marked at the text box, not at the file picker', async () => {
    fakeServer();
    await renderUpstreams('?action=new');
    const dialog = await openDialog();
    await press(dialog, /Gemini/);
    await press(dialog, /Google Cloud/);
    await press(dialog, /Credential file/);
    const box = await field(dialog, 'Paste credential JSON');
    type(box, '{"type":"service_acc');
    await press(dialog, 'Continue');
    await waitFor(() => expect(document.activeElement).toBe(box));
    expect(described(box)).toContain('valid Google credential');
    const picker = await field(dialog, 'Credential JSON file');
    expect(picker.getAttribute('aria-invalid')).not.toBe('true');
  });

  test('Enter goes on, a missing project is marked, and the name is filled in', async () => {
    const server = fakeServer({
      upstreams: [upstreamOf('vertex_api_key', 'Vertex API key')],
      replies: {
        'POST upstreams/preflight': CHECKED,
        'POST upstreams': CONFLICT,
      },
    });
    await renderUpstreams('?action=new');
    await screen.findAllByText('Vertex API key');
    const dialog = await openDialog();
    await press(dialog, /Gemini/);
    await press(dialog, /Google Cloud/);
    await press(dialog, /Cloud API key/);
    const key = await field(dialog, /^API key/);
    type(key, 'AIza-cloud-key');
    enter(key);

    const project = await field(dialog, /^Project ID/);
    await waitFor(() => expect(document.activeElement).toBe(project));
    expect(project.getAttribute('aria-invalid')).toBe('true');
    expect(posted(server, 'upstreams/preflight')).toHaveLength(0);

    type(project, 'acme');
    enter(project);
    const name = await field(dialog, 'Upstream name');
    expect(name.value).toBe('Vertex API key 2');
    enter(name);
    await waitFor(() => expect(name.getAttribute('aria-invalid')).toBe('true'));
    expect(posted(server, 'upstreams')).toHaveLength(1);
    expect(document.activeElement).toBe(name);

    type(name, '');
    expect(
      within(dialog)
        .getByRole('button', { name: 'Add upstream' })
        .hasAttribute('disabled'),
    ).toBe(true);
  });

  test('a credential can be typed; half of one is only judged on Continue', async () => {
    fakeServer();
    await renderUpstreams('?action=new');
    const dialog = await openDialog();
    await press(dialog, /Gemini/);
    await press(dialog, /Google Cloud/);
    await press(dialog, /Credential file/);
    const box = await field(dialog, 'Paste credential JSON');
    type(box, '{"type":"service_acc');
    expect(box.value).toBe('{"type":"service_acc');
    expect(within(dialog).queryByText(/valid Google credential/)).toBeNull();
    await press(dialog, 'Continue');
    expect(within(dialog).getByText(/valid Google credential/)).toBeDefined();

    type(box, '{"type":"service_account","project_id":"acme"}');
    expect(
      within(dialog).getByText('Credential loaded: Service account'),
    ).toBeDefined();
    expect(box.value).toBe('');
    expect((await field(dialog, /^Project ID/)).value).toBe('acme');
  });
});

describe('subscription', () => {
  const start = {
    authorize_url: 'https://claude.ai/oauth/authorize?state=draft-state',
    state_token: 'state',
  };

  test('a taken name is the error of the name field', async () => {
    fakeServer({
      replies: {
        'POST oauth/draft/start': start,
        'POST oauth/draft/complete': {
          state_token: 'state',
          suggested_name: 'qa',
          subscription_metadata: null,
          organization_metadata: null,
          mode: 'long_lived_365d',
          long_lived_fallback: false,
          fallback_reason: null,
          granted_expires_in_secs: null,
        },
        'POST upstreams/from-oauth-draft': CONFLICT,
      },
    });
    await renderUpstreams('?action=new');
    const dialog = await openDialog();
    await press(dialog, /Anthropic/);
    await press(dialog, /Subscription/);
    await press(dialog, 'I already have a code');
    const code = await field(dialog, 'Authorization code');
    type(code, 'oauthcode-1234567890abcdef');
    enter(code);
    const name = await field(dialog, 'Upstream name');
    enter(name);
    await waitFor(() => expect(described(name)).toContain('already exists'));
    expect(document.activeElement).toBe(name);
  });

  const signedIn = {
    state_token: 'state',
    suggested_name: 'qa',
    subscription_metadata: null,
    organization_metadata: null,
    mode: 'long_lived_365d',
    long_lived_fallback: false,
    fallback_reason: null,
    granted_expires_in_secs: null,
  };
  const pasteCode = async (dialog: HTMLElement) => {
    await press(dialog, 'I already have a code');
    const code = await field(dialog, 'Authorization code');
    type(code, 'oauthcode-1234567890abcdef');
    enter(code);
  };

  test('two clicks at once add one upstream, whose title takes focus', async () => {
    const made = upstreamOf('anthropic_oauth', 'made');
    const server = fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'other')],
      replies: {
        'POST oauth/draft/start': start,
        'POST oauth/draft/complete': signedIn,
        'POST upstreams/from-oauth-draft': () => {
          server.upstreams = [...server.upstreams, made];
          return made;
        },
      },
    });
    // The detail takes the place of the page the dialog was opened on.
    await renderUpstreams('?compare=true&action=new');
    const dialog = await openDialog();
    await press(dialog, /Anthropic/);
    await press(dialog, /Subscription/);
    await pasteCode(dialog);
    const add = await within(dialog).findByRole('button', {
      name: 'Add upstream',
    });
    fireEvent.click(add);
    fireEvent.click(add);
    await waitFor(() =>
      expect(document.activeElement?.textContent).toBe('made'),
    );
    expect(posted(server, 'upstreams/from-oauth-draft')).toHaveLength(1);
  });

  test('a used code leads to the button for a new link', async () => {
    fakeServer({
      replies: {
        'POST oauth/draft/start': start,
        'POST oauth/draft/complete': new Answer(400, {
          error: 'invalid_state',
          detail: 'already used, restart',
        }),
      },
    });
    await renderUpstreams('?action=new');
    const dialog = await openDialog();
    await press(dialog, /Anthropic/);
    await press(dialog, /Subscription/);
    await pasteCode(dialog);
    const again = await within(dialog).findByRole('button', {
      name: 'Get a new link',
    });
    expect(document.activeElement).toBe(again);
  });

  test('a code typed before going back is still there', async () => {
    fakeServer({ replies: { 'POST oauth/draft/start': start } });
    await renderUpstreams('?action=new');
    const dialog = await openDialog();
    await press(dialog, /Anthropic/);
    await press(dialog, /Subscription/);
    await press(dialog, 'I already have a code');
    type(await field(dialog, 'Authorization code'), 'half-a-code');
    await press(dialog, 'Back');
    await press(dialog, 'I already have a code');
    expect((await field(dialog, 'Authorization code')).value).toBe(
      'half-a-code',
    );
  });

  test('no sign-in starts, or goes on, before a method is chosen', async () => {
    const server = fakeServer({
      replies: {
        'POST oauth/draft/start': {
          authorize_url: null,
          state_token: 'device',
          provider: 'xai',
          flow: 'device_code',
          verification_url: 'https://auth.x.ai/device',
          user_code: 'CODE-1',
          poll_interval_secs: 1,
          expires_at_unix_secs: nowSecs() + 900,
        },
        'POST oauth/draft/complete': {
          status: 'pending',
          poll_interval_secs: 1,
        },
      },
    });
    await renderUpstreams('?action=new');
    const dialog = await openDialog();
    await press(dialog, /xAI/);
    await press(dialog, /Subscription/);
    await within(dialog).findByText('CODE-1');
    await press(dialog, 'Back');
    await press(dialog, 'Back');
    await press(dialog, /OpenAI/);
    await within(dialog).findByRole('button', { name: /Subscription/ });
    const asked = posted(server, 'oauth/draft/complete').length;
    await new Promise((resolve) => setTimeout(resolve, 1_300));
    expect(posted(server, 'oauth/draft/start')).toHaveLength(1);
    expect(posted(server, 'oauth/draft/complete')).toHaveLength(asked);
  });

  test('a sign-in that finished on its own is not lost without a question', async () => {
    let approved = false;
    const server = fakeServer({
      replies: {
        'POST oauth/draft/start': {
          authorize_url: null,
          state_token: 'device',
          provider: 'xai',
          flow: 'device_code',
          verification_url: 'https://auth.x.ai/device',
          user_code: 'CODE-1',
          poll_interval_secs: 1,
          expires_at_unix_secs: nowSecs() + 900,
        },
        'POST oauth/draft/complete': () =>
          approved ? signedIn : { status: 'pending', poll_interval_secs: 1 },
      },
    });
    await renderUpstreams('?action=new');
    const dialog = await openDialog();
    await press(dialog, /xAI/);
    await press(dialog, /Subscription/);
    await within(dialog).findByText('CODE-1');
    await press(dialog, 'Back');
    approved = true;
    const asked = posted(server, 'oauth/draft/complete').length;
    await waitFor(
      () =>
        expect(posted(server, 'oauth/draft/complete').length).toBeGreaterThan(
          asked,
        ),
      { timeout: 3_000 },
    );
    await new Promise((resolve) => setTimeout(resolve, 50));
    fireEvent.keyDown(document.activeElement ?? dialog, { key: 'Escape' });
    expect(
      await screen.findByRole('button', { name: 'Keep editing' }),
    ).toBeDefined();
  });

  test('a new link keeps the browser sign-in that was chosen', async () => {
    const server = fakeServer({
      replies: {
        'POST oauth/draft/start': async (request: Request) => {
          const { flow } = (await request.json()) as { flow?: string };
          return flow === 'browser'
            ? {
                authorize_url: 'https://auth.openai.com/authorize?state=s',
                state_token: 'browser',
                provider: 'openai',
                flow: 'paste_code',
              }
            : {
                authorize_url: null,
                state_token: 'device',
                provider: 'openai',
                flow: 'device_code',
                verification_url: 'https://auth.openai.com/device',
                user_code: 'CODE-1',
                poll_interval_secs: 30,
                expires_at_unix_secs: nowSecs() + 900,
              };
        },
        'POST oauth/draft/complete': async (request: Request) => {
          const { code } = (await request.json()) as { code?: string };
          return code
            ? new Answer(400, { error: 'expired', detail: 'expired' })
            : { status: 'pending', poll_interval_secs: 30 };
        },
      },
    });
    await renderUpstreams('?action=new');
    const dialog = await openDialog();
    await press(dialog, /OpenAI/);
    await press(dialog, /Subscription/);
    await press(dialog, /Use browser sign-in/);
    await press(dialog, 'I already have the address');
    const code = await field(dialog, 'Authorization code');
    type(
      code,
      'http://localhost:1455/auth/callback?code=ac_test-code_123&state=s',
    );
    enter(code);
    await press(dialog, 'Get a new link');
    await waitFor(() =>
      expect(
        posted(server, 'oauth/draft/start').map(
          ({ body }) => (body as { flow?: string }).flow,
        ),
      ).toEqual([undefined, 'browser', 'browser']),
    );
    expect(within(dialog).queryByText('CODE-1')).toBeNull();
  });

  test('closing asks once the sign-in page was opened', async () => {
    fakeServer({ replies: { 'POST oauth/draft/start': start } });
    await renderUpstreams('?action=new');
    const dialog = await openDialog();
    await press(dialog, /Anthropic/);
    await press(dialog, /Subscription/);
    fireEvent.click(
      await within(dialog).findByRole('link', { name: 'Sign in with Claude' }),
    );
    fireEvent.keyDown(await field(dialog, 'Authorization code'), {
      key: 'Escape',
    });
    expect(
      await screen.findByText('Closing discards this sign-in.'),
    ).toBeDefined();
  });

  test('a new code is not called copied', async () => {
    vi.stubGlobal('isSecureContext', true);
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: vi.fn(async () => {}) },
    });
    let codes = 0;
    fakeServer({
      replies: {
        'POST oauth/draft/start': () => ({
          authorize_url: null,
          state_token: 'device',
          provider: 'xai',
          flow: 'device_code',
          verification_url: 'https://auth.x.ai/device',
          user_code: `CODE-${++codes}`,
          poll_interval_secs: 1,
          expires_at_unix_secs: nowSecs() + 900,
        }),
        'POST oauth/draft/complete': () =>
          codes === 1
            ? new Answer(400, { error: 'access_denied', detail: 'denied' })
            : { status: 'pending', poll_interval_secs: 30 },
      },
    });
    await renderUpstreams('?action=new');
    const dialog = await openDialog();
    await press(dialog, /xAI/);
    await press(dialog, /Subscription/);
    await within(dialog).findByText('The sign-in was refused.');
    expect(within(dialog).queryByText('CODE-1')).toBeNull();
    await press(dialog, 'Get a new code');
    await within(dialog).findByText('CODE-2');
    await press(dialog, 'Copy');
    expect(
      await within(dialog).findByRole('button', { name: 'Copied' }),
    ).toBeDefined();
  });
});

describe('workload identity', () => {
  const identity = (id: string) => ({
    id,
    label: id.toUpperCase(),
    kind: 'kubernetes',
    target_summary: 'cluster',
    available: true,
    allowed_providers: [],
    compatible_providers: ['anthropic', 'openai'],
    supports_google_direct: false,
    upstream_count: 0,
  });
  const answer = (rule: string) =>
    JSON.stringify({
      schema: 'cc-lb.wif.handoff.v1',
      provider: 'anthropic',
      exchange_kind: 'anthropic_rfc7523',
      federation_rule_id: rule,
      organization_id: 'd816d349-7981-4b71-b6be-f28de13682ea',
      service_account_id: 'svac_account_01',
      identity_id: 'one',
      credit_grant: { total_amount_usd: 12.5 },
    });
  const serve = () =>
    fakeServer({
      replies: {
        'upstreams/catalog': {
          kinds: [],
          wif_runtime: {
            enabled: true,
            file_roots_configured: false,
            k8s_token_request_enabled: true,
            cloud_metadata_enabled: false,
            spiffe_socket_enabled: false,
            preflight_supported: true,
            identities: [identity('one'), identity('two')],
          },
        },
        'POST upstreams/wif/inspect-stage1': async (request: Request) => {
          const body = (await request.json()) as { identity_id: string };
          return {
            identity_id: body.identity_id,
            provider: 'anthropic',
            exchange_kind: 'anthropic_rfc7523',
            compatible: true,
            console_url: 'https://platform.claude.com',
            console_label: 'Open Console',
            probe_ok: true,
            issuer_reachability: 'public',
            claims: { iss: 'https://issuer.test' },
            requires_custom_audience: false,
            warnings: [],
            registration_steps: [],
          };
        },
      },
    });
  const open = async (id: string) => {
    await renderUpstreams(
      `?action=new&wifIdentity=${id}&wifProvider=anthropic`,
    );
    return openDialog();
  };
  const pick = async (dialog: HTMLElement, name: RegExp) => {
    fireEvent.click(
      within(dialog).getByRole('combobox', { name: 'Workload identity' }),
    );
    fireEvent.click(await screen.findByRole('option', { name }));
  };

  test('Enter saves nothing while a changed answer waits for Apply', async () => {
    const server = serve();
    const dialog = await open('one');
    paste(await field(dialog, 'Agent handoff JSON'), answer('fdrl_first_01'));
    const name = await field(dialog, 'Upstream name');
    // The name, below the fold, is where a good answer leads.
    expect(document.activeElement).toBe(name);
    expect(within(dialog).getByText('$12.50')).toBeDefined();

    await press(dialog, 'Paste again');
    const box = await field(dialog, 'Agent handoff JSON');
    expect(document.activeElement).toBe(box);
    type(box, answer('fdrl_other_01'));
    enter(await field(dialog, 'Upstream name'));
    expect(posted(server, 'upstreams')).toHaveLength(0);
    expect(
      within(dialog).getByRole('button', { name: 'Keep current' }),
    ).toBeDefined();
  });

  test('keeping the current answer returns focus to Paste again', async () => {
    serve();
    const dialog = await open('one');
    paste(await field(dialog, 'Agent handoff JSON'), answer('fdrl_first_01'));
    await press(dialog, 'Paste again');
    await press(dialog, 'Keep current');
    expect(document.activeElement).toBe(
      within(dialog).getByRole('button', { name: 'Paste again' }),
    );
  });

  test('an impossible credit grant is refused at its field', async () => {
    const server = serve();
    const dialog = await open('one');
    paste(await field(dialog, 'Agent handoff JSON'), answer('fdrl_first_01'));
    await press(dialog, 'Edit fields');
    // Text, so that the wheel cannot change it.
    expect((await field(dialog, 'Grant total (USD)')).type).toBe('text');
    type(await field(dialog, 'Already spent (USD)'), '900');
    await press(dialog, 'Hide fields');
    enter(await field(dialog, 'Upstream name'));

    const spent = await field(dialog, 'Already spent (USD)');
    await waitFor(() => expect(document.activeElement).toBe(spent));
    expect(described(spent)).toBe('Cannot be above the total.');
    expect(posted(server, 'upstreams')).toHaveLength(0);

    type(spent, '2.5');
    enter(spent);
    await waitFor(() => expect(posted(server, 'upstreams')).toHaveLength(1));
  });

  test('an identity the server does not know is never replaced', async () => {
    serve();
    const dialog = await open('missing');
    const select = await within(dialog).findByRole('combobox', {
      name: 'Workload identity',
    });
    expect(dialog.textContent).toContain('missing is not on this server');
    expect(select.textContent).not.toMatch(/one|two/);
    await pick(dialog, /two/);
    await waitFor(() =>
      expect(dialog.textContent).not.toContain('is not on this server'),
    );
  });

  test('an answer returns with the identity it was given for', async () => {
    serve();
    const dialog = await open('one');
    paste(await field(dialog, 'Agent handoff JSON'), answer('fdrl_first_01'));
    expect(await within(dialog).findByText('fdrl_first_01')).toBeDefined();
    await pick(dialog, /two/);
    await waitFor(() =>
      expect(within(dialog).queryByText('fdrl_first_01')).toBeNull(),
    );
    await pick(dialog, /one/);
    expect(await within(dialog).findByText('fdrl_first_01')).toBeDefined();
  });
});

describe('the dialog on the page', () => {
  test('Back closes it and leaves the page under it as it was', async () => {
    fakeServer({ upstreams: [upstreamOf('anthropic_oauth', 'main')] });
    const { router } = await renderUpstreams('?compare=true');
    fireEvent.click(
      await screen.findByRole('button', { name: 'Add upstream' }),
    );
    await openDialog();
    await waitFor(() =>
      expect(router.history.location.state.overlayEntry).toBeTruthy(),
    );
    router.history.back();
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(router.state.location.search).toMatchObject({ compare: true });
  });

  test('the second click of a double click chooses no sign-in method', async () => {
    fakeServer();
    await renderUpstreams('?action=new');
    const dialog = await openDialog();
    fireEvent.click(within(dialog).getByRole('button', { name: /OpenAI/ }), {
      detail: 1,
    });
    fireEvent.click(
      await within(dialog).findByRole('button', { name: /Subscription/ }),
      { detail: 2 },
    );
    expect(
      within(dialog).getByRole('button', { name: /Subscription/ }),
    ).toBeDefined();
  });

  test('a new upstream is shown although the filters would hide it', async () => {
    const made = upstreamOf('anthropic_api_key', 'made');
    const server = fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'main')],
      latest: { main: [reading('5h', 10)] },
      replies: {
        'POST upstreams/preflight': CHECKED,
        'POST upstreams': () => {
          server.upstreams = [...server.upstreams, made];
          return made;
        },
        'PUT upstreams/id-made/api-key': made,
      },
    });
    const { router } = await renderUpstreams('?auth=oauth&action=new');
    const dialog = await openDialog();
    await press(dialog, /Anthropic/);
    await press(dialog, /API key/);
    type(await field(dialog, /^API key/), KEY);
    enter(await field(dialog, /^API key/));
    enter(await field(dialog, 'Upstream name'));
    await waitFor(() =>
      expect(router.state.location.search).toEqual({
        selectedId: 'id-made',
      }),
    );
    await waitFor(() =>
      expect(
        document.querySelector('[data-entity-id="id-made"]'),
      ).not.toBeNull(),
    );
  });
});
