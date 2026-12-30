// Adding an upstream and signing in again, from the Upstreams page through to
// what the list shows afterwards. The steps themselves are tested with the
// connect dialogs.
import {
  act,
  cleanup,
  fireEvent,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import {
  DAY,
  fakeServer,
  HOUR,
  nowSecs,
  renderUpstreams,
  upstreamOf,
} from '../lib/test-utils/upstreamsPage';

const CODE = 'oauthcode-1234567890abcdef';
const AUTHORIZE_URL = 'https://claude.ai/oauth/authorize?state=draft-state';

beforeEach(() => {
  window.localStorage.clear();
  window.sessionStorage.clear();
  window.scrollTo = vi.fn();
  Element.prototype.scrollIntoView = vi.fn();
});
afterEach(() => {
  vi.useRealTimers();
  cleanup();
  vi.unstubAllGlobals();
});

const press = async (dialog: HTMLElement, name: string | RegExp) =>
  fireEvent.click(await within(dialog).findByRole('button', { name }));

async function pasteCode(dialog: HTMLElement) {
  await press(dialog, 'I already have a code');
  const input = within(dialog).getByRole('textbox', {
    name: 'Authorization code',
  });
  fireEvent.change(input, { target: { value: CODE } });
  fireEvent.keyDown(input, { key: 'Enter' });
}

const account = (email: string, uuid: string, tier: string) => ({
  organization_type: tier,
  rate_limit_tier: null,
  account_email: email,
  account_uuid: uuid,
  account_display_name: null,
  organization_name: null,
  organization_uuid: `org-${uuid}`,
});

describe('adding an API key', () => {
  test('stays locked until the key is stored, and submits once', async () => {
    const created = Promise.withResolvers<object>();
    const installed = Promise.withResolvers<object>();
    const upstream = upstreamOf('anthropic_api_key', 'fresh');
    const server = fakeServer({
      replies: {
        'POST upstreams/preflight': {
          verdict: 'ok',
          key_hint: 'sk-ant-...test',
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
        },
        'POST upstreams': () => created.promise,
        'PUT upstreams/id-fresh/api-key': () => installed.promise,
      },
    });
    const { router } = await renderUpstreams('?action=new');
    const dialog = await screen.findByRole('dialog', { name: 'Add upstream' });
    await press(dialog, /Anthropic/);
    await press(dialog, /API key/);
    fireEvent.change(within(dialog).getByLabelText(/API key/), {
      target: { value: 'sk-ant-api03-test' },
    });
    await press(dialog, 'Check key');
    const name = await within(dialog).findByRole('textbox', {
      name: /name/i,
    });
    fireEvent.change(name, { target: { value: 'fresh' } });
    const submit = within(dialog).getByTestId('upstream-connect-submit');
    fireEvent.click(submit);
    const writes = () =>
      server.requests
        .filter(
          ({ method, path }) =>
            method !== 'GET' && path !== 'upstreams/preflight',
        )
        .map(({ method, path }) => `${method} ${path}`);
    await waitFor(() => expect(writes()).toEqual(['POST upstreams']));

    fireEvent.click(submit);
    fireEvent.keyDown(dialog, { key: 'Escape' });
    expect(
      within(dialog)
        .getByRole('button', { name: 'Cancel' })
        .hasAttribute('disabled'),
    ).toBe(true);
    expect(writes()).toEqual(['POST upstreams']);

    // The upstream exists without its key now: leaving would strand it.
    server.upstreams = [upstream];
    created.resolve(upstream);
    await waitFor(() =>
      expect(writes()).toEqual([
        'POST upstreams',
        'PUT upstreams/id-fresh/api-key',
      ]),
    );
    fireEvent.keyDown(dialog, { key: 'Escape' });
    expect(screen.getByRole('dialog', { name: 'Add upstream' })).toBeDefined();
    installed.resolve(upstream);
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        selectedId: 'id-fresh',
      }),
    );
  });
});

describe('signing in again', () => {
  const connected = (email: string, uuid: string) => {
    const server = fakeServer({
      upstreams: [
        upstreamOf('anthropic_oauth', 'main', {
          subscription_plan: {
            organization_metadata: {
              organization_type: 'claude_pro',
              rate_limit_tier: null,
            },
          } as never,
        }),
      ],
    });
    server.replies = {
      'upstreams/id-main/subscription-metadata': {
        upstream_id: 'id-main',
        subscription_metadata: null,
        organization_metadata: account(
          'alice@example.com',
          'alice',
          'claude_pro',
        ),
      },
      'POST upstreams/id-main/oauth/start': {
        authorize_url: AUTHORIZE_URL,
        state_token: 'state',
        revision: 2,
      },
      'POST upstreams/id-main/oauth/complete': {
        upstream_id: 'id-main',
        expires_at_unix_secs: nowSecs() + HOUR,
        access_token_fingerprint: 'fp',
        mode: 'long_lived_365d',
        long_lived_fallback: false,
        fallback_reason: null,
        granted_expires_in_secs: null,
      },
      'POST upstreams/id-main/subscription-metadata/refresh': () => {
        const [main] = server.upstreams;
        if (main) {
          server.upstreams = [
            {
              ...main,
              subscription_plan: {
                organization_metadata: {
                  organization_type: 'claude_max',
                  rate_limit_tier: null,
                },
              } as never,
            },
          ];
        }
        return {
          upstream_id: 'id-main',
          subscription_metadata: null,
          organization_metadata: account(email, uuid, 'claude_max'),
        };
      },
    };
    return server;
  };

  test('warns when it moved the upstream to another account', async () => {
    connected('bob@example.com', 'bob');
    await renderUpstreams('?selectedId=id-main&action=reconnect');
    const dialog = await screen.findByRole('dialog', {
      name: 'Reconnect main',
    });
    const link = await within(dialog).findByRole('link', {
      name: 'Sign in with Claude',
    });
    expect(link.getAttribute('href')).toBe(AUTHORIZE_URL);
    // The expected account is named before anyone signs in.
    expect(dialog.textContent).toContain('alice@example.com');
    await pasteCode(dialog);
    await waitFor(() =>
      expect(dialog.textContent).toContain('bob@example.com'),
    );
    expect(dialog.textContent).toContain('alice@example.com');
    expect(dialog.textContent).toMatch(/different|another|not the same/i);
  });

  test('with the same account it updates the plan in the list', async () => {
    connected('alice@example.com', 'alice');
    await renderUpstreams('?selectedId=id-main&action=reconnect');
    const dialog = await screen.findByRole('dialog', {
      name: 'Reconnect main',
    });
    const row = () =>
      document.querySelector('[data-entity-id="id-main"]')?.textContent;
    expect(row()).toContain('Claude Pro');
    await within(dialog).findByRole('link', { name: 'Sign in with Claude' });
    await pasteCode(dialog);
    const done = await within(dialog).findByRole('button', { name: 'Done' });
    // Enter closes it, as it went on in every step before.
    expect(document.activeElement).toBe(done);
    await waitFor(() => expect(row()).toContain('Claude Max'));
    expect(dialog.textContent).not.toMatch(/different|another account/i);
  });
});

describe('a sign-in that expires before it is saved', () => {
  test('offers a fresh sign-in instead of saving', async () => {
    vi.useFakeTimers({
      toFake: ['Date', 'setInterval', 'clearInterval'],
    });
    const server = fakeServer({
      replies: {
        'POST oauth/draft/start': {
          authorize_url: AUTHORIZE_URL,
          state_token: 'state',
        },
        'POST oauth/draft/complete': {
          state_token: 'state',
          suggested_name: 'OAuth Account',
          subscription_metadata: null,
          organization_metadata: null,
          mode: 'long_lived_365d',
          long_lived_fallback: false,
          fallback_reason: null,
          granted_expires_in_secs: 365 * DAY,
        },
      },
    });
    await renderUpstreams('?action=new');
    const dialog = await screen.findByRole('dialog', { name: 'Add upstream' });
    await press(dialog, /Anthropic/);
    await press(dialog, /Subscription/);
    await within(dialog).findByRole('link', { name: 'Sign in with Claude' });
    await pasteCode(dialog);
    await within(dialog).findByRole('button', { name: 'Add upstream' });
    await act(async () => {
      vi.advanceTimersByTime(16 * 60 * 1000);
    });
    expect(
      within(dialog).queryByRole('button', { name: 'Add upstream' }),
    ).toBeNull();
    await press(dialog, 'Sign in again');
    await within(dialog).findByRole('link', { name: 'Sign in with Claude' });
    expect(
      server.requests.some(({ path }) => path === 'upstreams/from-oauth-draft'),
    ).toBe(false);
  });
});
