import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import {
  ApiError,
  type OAuthProvider,
  type OrganizationMetadataInner,
  type Upstream,
} from '../../../lib/api';
import { createSdkTestAgent } from '../../../lib/test-utils/ui-sdk';
import {
  AccountCard,
  DeviceCodePanel,
  friendlyCompleteError,
  IdentityVerdictNotice,
  TokenLifetimeNote,
} from './parts';
import {
  UpstreamConnectDialog,
  type UpstreamConnectTarget,
} from './UpstreamConnectDialog';
import {
  type AccountIdentity,
  type ConnectOutcome,
  compareIdentity,
  identityOfResult,
  oauthCompleteErrorMessage,
} from './useOAuthConnectSession';

let route: (path: string, body: unknown) => { status: number; body: unknown };
const calls: { path: string; body: unknown }[] = [];

const success = {
  state_token: 'state-token',
  suggested_name: 'Linked account',
  subscription_metadata: null,
  organization_metadata: null,
  mode: 'refreshing',
  long_lived_fallback: false,
  fallback_reason: null,
  granted_expires_in_secs: null,
};

const upstream = (kind: Upstream['kind']): Upstream => ({
  id: `${kind}-1`,
  name: `${kind} account`,
  kind,
  enabled: true,
  base_url: null,
  api_key_access: null,
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  spec_revision: 1,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
});

function startResponse(provider: 'openai' | 'gemini' | 'xai' | 'muse') {
  return provider !== 'gemini'
    ? {
        authorize_url: null,
        state_token: 'device-state',
        provider,
        flow: 'device_code',
        verification_url:
          provider === 'xai'
            ? 'https://auth.x.ai/device'
            : provider === 'muse'
              ? 'https://auth.meta.com/oauth/device/'
              : 'https://auth.openai.com/codex/device',
        user_code: 'ABCD-EFGH',
        poll_interval_secs: 1,
        expires_at_unix_secs: Math.floor(Date.now() / 1000) + 900,
      }
    : {
        authorize_url:
          'https://accounts.google.com/o/oauth2/auth?state=google-state',
        state_token: 'google-state-token',
        provider,
        flow: 'browser',
        expires_at_unix_secs: Math.floor(Date.now() / 1000) + 900,
      };
}

function browserStartResponse() {
  return {
    authorize_url: 'https://auth.openai.com/oauth/authorize?state=openai-state',
    state_token: 'openai-state-token',
    provider: 'openai' as const,
    flow: 'paste_code' as const,
  };
}

function isBrowserFlow(body: unknown): boolean {
  return (
    body !== null &&
    typeof body === 'object' &&
    'flow' in body &&
    body.flow === 'browser'
  );
}

function renderDialog(target: UpstreamConnectTarget) {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const onClose = vi.fn();
  const onCreated = vi.fn();
  render(
    <QueryClientProvider client={queryClient}>
      <UpstreamConnectDialog
        target={target}
        onClose={onClose}
        onCreated={onCreated}
      />
    </QueryClientProvider>,
  );
  return { dialog: () => screen.getByRole('dialog'), onClose, onCreated };
}

function response(body: unknown, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

function accountIdentity(
  overrides: Partial<AccountIdentity> = {},
): AccountIdentity {
  return {
    email: 'account@example.com',
    displayName: null,
    accountUuid: 'account-uuid',
    organizationName: null,
    organizationType: null,
    rateLimitTier: null,
    plan: null,
    projectId: null,
    ...overrides,
  };
}

function reconnectOutcome(
  provider: OAuthProvider,
  overrides: Partial<ConnectOutcome> = {},
): ConnectOutcome {
  return {
    provider,
    mode: 'refreshing',
    longLivedFallback: false,
    fallbackReason: null,
    grantedExpiresInSecs: null,
    account: accountIdentity(),
    draft: null,
    verdict: 'same',
    previousAccount: accountIdentity(),
    ...overrides,
  };
}

async function chooseSubscription(
  dialog: HTMLElement,
  provider: 'OpenAI' | 'Gemini' | 'xAI' | 'Muse',
) {
  await act(async () => {
    fireEvent.click(
      within(dialog).getByRole('button', { name: new RegExp(provider) }),
    );
  });
  await act(async () => {
    fireEvent.click(
      within(dialog).getByRole('button', { name: /Subscription/ }),
    );
  });
}
beforeEach(() => {
  calls.length = 0;
  route = () => ({ status: 404, body: { error: 'unexpected' } });
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const path = String(input);
      const body =
        typeof init?.body === 'string' ? JSON.parse(init.body) : null;
      calls.push({ path, body });
      const result = route(path, body);
      return response(result.body, result.status);
    }),
  );
});

afterEach(async () => {
  cleanup();
  // Flush jsdom's pending render before discarding its fake timer handle.
  if (vi.isFakeTimers()) await vi.runOnlyPendingTimersAsync();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe('provider subscription OAuth flows', () => {
  test('OpenAI device panel renders the verification link, code, copy action, and waiting status', () => {
    const session = {
      provider: 'openai' as const,
      flow: 'device_code' as const,
      phase: 'ready' as const,
      authorizeUrl: null,
      verificationUrl: 'https://auth.openai.com/codex/device',
      userCode: 'ABCD-EFGH',
      pollIntervalSecs: 1,
      oauthState: null,
      remainingMs: 900_000,
      startError: null,
      startNotice: null,
      restart: vi.fn(async () => {}),
      startBrowser: vi.fn(async () => {}),
      complete: vi.fn(async () => null),
      completing: false,
      polling: true,
      completeError: null,
      clearCompleteError: vi.fn(),
      outcome: null,
    };
    render(<DeviceCodePanel session={session} />);
    expect(
      screen
        .getByRole('link', { name: /Sign in with ChatGPT/ })
        .getAttribute('href'),
    ).toBe('https://auth.openai.com/codex/device');
    expect(screen.getByText('ABCD-EFGH')).toBeDefined();
    expect(screen.getByRole('button', { name: 'Copy' })).toBeDefined();
    expect(screen.getByText('Waiting for sign-in…')).toBeDefined();
    expect(
      screen.getByRole('button', {
        name: 'Device sign-in turned off by your workspace? Use browser sign-in',
      }),
    ).toBeDefined();
  });

  test.each(['callback URL', 'bare code'])(
    'Gemini browser flow accepts a %s and reaches the name step',
    async (pasteKind) => {
      const googleCode = `4/0AVGzR1${'a'.repeat(60)}`;
      const callbackUrl = `http://localhost:51121/oauth-callback?code=${encodeURIComponent(googleCode)}&state=google-state`;
      const paste = pasteKind === 'callback URL' ? callbackUrl : googleCode;
      let completeBody: unknown = null;
      route = (path, body) => {
        if (path === '/admin/v1/oauth/draft/start')
          return { status: 200, body: startResponse('gemini') };
        if (path === '/admin/v1/oauth/draft/complete') {
          completeBody = body;
          return {
            status: 200,
            body: {
              ...success,
              provider: 'gemini',
              account_email: 'gemini@example.com',
              project_id: 'gemini-work-project',
              plan: 'standard-tier',
            },
          };
        }
        return { status: 404, body: {} };
      };
      const rendered = renderDialog({ mode: 'create' });
      await chooseSubscription(rendered.dialog(), 'Gemini');
      expect(
        within(rendered.dialog()).getByText('Approve access in a Google tab'),
      ).toBeDefined();
      const signIn = within(rendered.dialog()).getByRole('link', {
        name: 'Sign in with Google',
      });
      expect(signIn.getAttribute('href')).toBe(
        startResponse('gemini').authorize_url,
      );
      expect(signIn.getAttribute('target')).toBe('_blank');
      expect(
        within(rendered.dialog()).getByText(/page that won't load/).textContent,
      ).toContain('localhost:51121');
      expect(
        within(rendered.dialog()).queryByText(/codeassist\.google\.com/),
      ).toBeNull();
      fireEvent.click(
        within(rendered.dialog()).getByRole('link', {
          name: 'Sign in with Google',
        }),
      );
      const dialog = rendered.dialog();
      const code = within(dialog).getByLabelText('Authorization code');
      fireEvent.change(code, { target: { value: 'short' } });
      expect(within(dialog).getByText(/cut off/)).toBeDefined();
      fireEvent.change(code, {
        target: {
          value: `http://localhost:51121/oauth-callback?code=${encodeURIComponent(googleCode)}&state=older-state`,
        },
      });
      expect(
        within(dialog).getByText(/different or older sign-in/),
      ).toBeDefined();
      expect(
        (
          within(dialog).getByRole('button', {
            name: 'Connect',
          }) as HTMLButtonElement
        ).disabled,
      ).toBe(true);
      expect(completeBody).toBeNull();
      fireEvent.change(code, { target: { value: paste } });
      fireEvent.click(within(dialog).getByRole('button', { name: 'Connect' }));
      const name = (await within(dialog).findByLabelText(
        'Upstream name',
      )) as HTMLInputElement;
      expect(name.value).toBe('gemini@example.com · Standard Tier');
      fireEvent.change(name, { target: { value: 'My Gemini account' } });
      expect(name.value).toBe('My Gemini account');
      expect(completeBody).toEqual({
        state_token: 'google-state-token',
        code: paste,
      });
      expect(within(dialog).queryByLabelText('Credential JSON')).toBeNull();
      expect(within(dialog).getByText('gemini@example.com')).toBeDefined();
      expect(
        within(dialog).getByText(
          /Standard Tier · Project: gemini-work-project/,
        ),
      ).toBeDefined();
      expect(within(dialog).queryByLabelText('Project ID')).toBeNull();
    },
  );

  test.each(['openai', 'xai'] as const)(
    '%s device flow polls pending responses and reaches the name step',
    async (provider) => {
      vi.useFakeTimers();
      let completeCalls = 0;
      route = (path) => {
        if (path === '/admin/v1/oauth/draft/start')
          return { status: 200, body: startResponse(provider) };
        if (path === '/admin/v1/oauth/draft/complete') {
          completeCalls += 1;
          return completeCalls <= 2
            ? {
                status: 202,
                body: { status: 'pending', poll_interval_secs: 2 },
              }
            : {
                status: 200,
                body: {
                  ...success,
                  provider,
                  suggested_name: 'operator',
                  account_email: 'operator@example.com',
                  plan: 'team',
                },
              };
        }
        return { status: 404, body: {} };
      };
      const rendered = renderDialog({ mode: 'create' });
      await chooseSubscription(
        rendered.dialog(),
        provider === 'xai' ? 'xAI' : 'OpenAI',
      );
      if (provider === 'xai') {
        expect(
          calls.find((call) => call.path === '/admin/v1/oauth/draft/start')
            ?.body,
        ).toEqual({
          provider: 'xai',
          flow: 'device_code',
        });
        expect(
          within(rendered.dialog()).getByText('Approve access in a Grok tab'),
        ).toBeDefined();
        expect(within(rendered.dialog()).getByText('ABCD-EFGH')).toBeDefined();
        expect(
          within(rendered.dialog())
            .getByRole('link', { name: 'Sign in with Grok' })
            .getAttribute('href'),
        ).toBe('https://auth.x.ai/device');
      }
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(completeCalls).toBeGreaterThanOrEqual(1);
      expect(
        within(rendered.dialog()).getByText('Waiting for sign-in…'),
      ).toBeDefined();
      await act(async () => {
        await vi.advanceTimersByTimeAsync(2000);
        await Promise.resolve();
        await Promise.resolve();
      });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(2000);
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(completeCalls).toBeGreaterThanOrEqual(3);
      const name = within(rendered.dialog()).getByLabelText(
        'Upstream name',
      ) as HTMLInputElement;
      expect(name.value).toBe(
        provider === 'xai' ? 'Team · operator' : 'ChatGPT Team · operator',
      );
      expect(
        within(rendered.dialog())
          .getByRole('button', { name: 'Add upstream' })
          .hasAttribute('disabled'),
      ).toBe(false);
    },
  );
  test('Muse connects by device code and names the upstream after its plan', async () => {
    vi.useFakeTimers();
    let completeCalls = 0;
    route = (path) => {
      if (path === '/admin/v1/oauth/draft/start')
        return { status: 200, body: startResponse('muse') };
      if (path === '/admin/v1/oauth/draft/complete') {
        completeCalls += 1;
        return completeCalls === 1
          ? { status: 202, body: { status: 'pending', poll_interval_secs: 1 } }
          : {
              status: 200,
              body: {
                ...success,
                provider: 'muse',
                mode: null,
                suggested_name: 'operator',
                account_email: 'operator@example.com',
                plan: '1234567890',
                plan_name: 'Muse Code Power Usage',
              },
            };
      }
      return { status: 404, body: {} };
    };
    const rendered = renderDialog({ mode: 'create' });
    await chooseSubscription(rendered.dialog(), 'Muse');
    const dialog = () => within(rendered.dialog());
    expect(
      calls.find((call) => call.path === '/admin/v1/oauth/draft/start')?.body,
    ).toEqual({ provider: 'muse', flow: 'device_code' });
    expect(dialog().getByText('Approve access in a Meta tab')).toBeDefined();
    expect(dialog().getByText('ABCD-EFGH')).toBeDefined();
    expect(
      dialog().getByText(/Meta limits it to requests from Muse Code/),
    ).toBeDefined();
    expect(
      dialog()
        .getByRole('link', { name: 'Sign in with Meta' })
        .getAttribute('href'),
    ).toBe('https://auth.meta.com/oauth/device/');

    for (let poll = 0; poll < 3; poll += 1) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(1000);
        await Promise.resolve();
      });
    }
    const name = dialog().getByLabelText('Upstream name') as HTMLInputElement;
    expect(name.value).toBe('Muse Code Power Usage · operator');
    expect(dialog().queryByText(/renews automatically|Long-lived/)).toBeNull();
  });

  test('Muse reconnect stops polling when a different account signs in', async () => {
    vi.useFakeTimers();
    let polls = 0;
    const detail =
      'Reconnect with the same Meta account as the saved upstream.';
    route = (path) => {
      if (path.endsWith('/oauth/start'))
        return { status: 200, body: startResponse('muse') };
      if (path.endsWith('/oauth/complete')) {
        polls += 1;
        return {
          status: 409,
          body: { error: 'account_mismatch', detail },
        };
      }
      return { status: 404, body: {} };
    };
    const rendered = renderDialog({
      mode: 'reconnect',
      upstream: upstream('muse_oauth'),
    });
    await act(async () => {});
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
    });
    expect(polls).toBe(1);
    const dialog = within(rendered.dialog());
    expect(dialog.getByText((text) => text.includes(detail))).toBeDefined();
    expect(
      dialog.getByRole('button', { name: 'Get a new link' }),
    ).toBeDefined();
  });

  test('OpenAI device sign-in falls back to browser sign-in when unavailable', async () => {
    route = (path, body) => {
      if (path === '/admin/v1/oauth/draft/start') {
        return isBrowserFlow(body)
          ? { status: 200, body: browserStartResponse() }
          : {
              status: 404,
              body: { error: 'device_login_unavailable' },
            };
      }
      return { status: 404, body: {} };
    };
    const rendered = renderDialog({ mode: 'create' });
    await chooseSubscription(rendered.dialog(), 'OpenAI');
    const dialog = rendered.dialog();
    expect(
      await within(dialog).findByText(
        'Device sign-in is turned off by this workspace, so browser sign-in is ready instead.',
      ),
    ).toBeDefined();
    expect(
      within(dialog).getByRole('link', { name: 'Sign in with ChatGPT' }),
    ).toBeDefined();
    expect(
      calls.some(
        (call) =>
          call.path === '/admin/v1/oauth/draft/start' &&
          call.body !== null &&
          typeof call.body === 'object' &&
          'flow' in call.body &&
          call.body.flow === 'browser',
      ),
    ).toBe(true);
  });

  test('Gemini sign-in names the missing OAuth client configuration', async () => {
    route = (path) => {
      if (path === '/admin/v1/oauth/draft/start') {
        return {
          status: 400,
          body: {
            error: 'oauth_client_not_configured',
            detail:
              'Configure oauth.antigravity.client_id and oauth.antigravity.client_secret before starting Gemini subscription OAuth.',
            stage: null,
            provider_error: null,
            provider_status: null,
          },
        };
      }
      return { status: 404, body: {} };
    };
    const rendered = renderDialog({ mode: 'create' });
    await chooseSubscription(rendered.dialog(), 'Gemini');
    expect(
      await within(rendered.dialog()).findByText(
        /Configure oauth\.antigravity\.client_id and oauth\.antigravity\.client_secret/,
      ),
    ).toBeDefined();
  });

  test('SDK Back returns from credential choice without starting sign-in', async () => {
    const agent = createSdkTestAgent();
    const { dialog } = renderDialog({ mode: 'create' });
    fireEvent.click(within(dialog()).getByRole('button', { name: /^OpenAI/ }));
    expect(
      within(dialog()).getByRole('button', { name: /Subscription/ }),
    ).toBeDefined();

    const [back] = await agent.query({ kind: 'button', text: 'Back' });
    if (!back) throw new Error('Expected the SDK Back button');
    await agent.act([{ ref: back.ref, action: 'press' }]);

    expect(within(dialog()).getByText('Choose provider')).toBeDefined();
    expect(
      within(dialog()).queryByRole('button', { name: /Subscription/ }),
    ).toBeNull();
    expect(
      calls.some(({ path }) => path === '/admin/v1/oauth/draft/start'),
    ).toBe(false);
  });

  test('OpenAI browser sign-in accepts the pasted localhost callback URL', async () => {
    let completeBody: unknown = null;
    route = (path, body) => {
      if (path === '/admin/v1/oauth/draft/start')
        return { status: 200, body: browserStartResponse() };
      if (path === '/admin/v1/oauth/draft/complete') {
        completeBody = body;
        return {
          status: 200,
          body: {
            ...success,
            provider: 'openai',
            suggested_name: 'browser',
            account_email: 'browser@example.com',
            plan: 'pro',
          },
        };
      }
      return { status: 404, body: {} };
    };
    const rendered = renderDialog({ mode: 'create' });
    await chooseSubscription(rendered.dialog(), 'OpenAI');
    const dialog = rendered.dialog();
    fireEvent.click(
      within(dialog).getByRole('link', { name: 'Sign in with ChatGPT' }),
    );
    const callbackUrl =
      'http://localhost:1455/auth/callback?code=ac_test-code_123&scope=openid+profile+email+offline_access&state=openai-state';
    fireEvent.change(within(dialog).getByLabelText('Authorization code'), {
      target: { value: callbackUrl },
    });
    const agent = createSdkTestAgent();
    const [code] = await agent.query({
      kind: 'input',
      text: 'Authorization code',
    });
    expect(code?.value === '[redacted]').toBe(true);
    expect(JSON.stringify(agent.snapshot()).includes('ac_test-code_123')).toBe(
      false,
    );

    fireEvent.click(within(dialog).getByRole('button', { name: 'Connect' }));
    const name = (await within(dialog).findByLabelText(
      'Upstream name',
    )) as HTMLInputElement;
    expect(name.value).toBe('ChatGPT Pro 200 · browser');
    expect(completeBody).toEqual({
      state_token: 'openai-state-token',
      code: callbackUrl,
    });
  });

  test('OpenAI browser sign-in explains a callback from another session', async () => {
    let completeCalls = 0;
    route = (path) => {
      if (path === '/admin/v1/oauth/draft/start')
        return { status: 200, body: browserStartResponse() };
      if (path === '/admin/v1/oauth/draft/complete') {
        completeCalls += 1;
        return { status: 200, body: { ...success, provider: 'openai' } };
      }
      return { status: 404, body: {} };
    };
    const rendered = renderDialog({ mode: 'create' });
    await chooseSubscription(rendered.dialog(), 'OpenAI');
    const dialog = rendered.dialog();
    fireEvent.click(
      within(dialog).getByRole('link', { name: 'Sign in with ChatGPT' }),
    );
    fireEvent.change(within(dialog).getByLabelText('Authorization code'), {
      target: {
        value:
          'http://localhost:1455/auth/callback?code=ac_test-code_123&state=other-state',
      },
    });
    expect(
      within(dialog).getByText(
        'This code is from a different or older sign-in. Use the link above again and copy the new code.',
      ),
    ).toBeDefined();
    expect(completeCalls).toBe(0);
  });

  test.each([
    [
      'missing_existing_identity',
      409,
      'The saved account identity could not be verified.',
    ],
    [
      'missing_account_identity',
      400,
      'The provider did not return an account identity.',
    ],
    [
      'account_mismatch',
      409,
      'Reconnect with the same xAI account as the saved upstream.',
    ],
    ['invalid_state', 400, 'OAuth device authorization changed or was used'],
  ] as const)(
    'xAI reconnect stops polling after %s and keeps the error visible',
    async (error, status, detail) => {
      vi.useFakeTimers();
      let polls = 0;
      let starts = 0;
      route = (path) => {
        if (path.endsWith('/oauth/start')) {
          starts += 1;
          return { status: 200, body: startResponse('xai') };
        }
        if (path.endsWith('/oauth/complete')) {
          polls += 1;
          if (polls === 2) return { status, body: { error, detail } };
          return { status: 202, body: { status: 'pending' } };
        }
        return { status: 404, body: {} };
      };
      const rendered = renderDialog({
        mode: 'reconnect',
        upstream: upstream('xai_oauth'),
      });
      const dialog = within(rendered.dialog());
      await act(async () => {});
      expect(dialog.getByText('Waiting for sign-in…')).toBeDefined();
      await act(async () => {
        await vi.advanceTimersByTimeAsync(1000);
      });
      expect(dialog.getByText((text) => text.includes(detail))).toBeDefined();
      await act(async () => {
        await vi.advanceTimersByTimeAsync(3000);
      });
      expect(polls).toBe(2);
      expect(dialog.getByText((text) => text.includes(detail))).toBeDefined();
      await act(async () => {
        fireEvent.click(dialog.getByRole('button', { name: 'Get a new link' }));
      });
      expect(starts).toBe(2);
      expect(polls).toBe(3);
      expect(dialog.getByText('Waiting for sign-in…')).toBeDefined();
    },
  );

  test('expired OpenAI device flow can be restarted', async () => {
    vi.useFakeTimers();
    let starts = 0;
    route = (path) => {
      if (path === '/admin/v1/oauth/draft/start') {
        starts += 1;
        return {
          status: 200,
          body: {
            ...startResponse('openai'),
            expires_at_unix_secs: Math.floor(Date.now() / 1000) + 1,
          },
        };
      }
      if (path === '/admin/v1/oauth/draft/complete')
        return {
          status: 202,
          body: { status: 'pending', poll_interval_secs: 30 },
        };
      return { status: 404, body: {} };
    };
    const rendered = renderDialog({ mode: 'create' });
    await chooseSubscription(rendered.dialog(), 'OpenAI');
    await act(async () => {
      await vi.runOnlyPendingTimersAsync();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(
      within(rendered.dialog()).getByText('Sign-in link expired'),
    ).toBeDefined();
    fireEvent.click(
      within(rendered.dialog()).getByRole('button', { name: 'Get a new link' }),
    );
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(starts).toBe(2);
  });
  test('reconnects OpenAI through browser sign-in after choosing the fallback', async () => {
    let browserStarted = false;
    route = (path, body) => {
      if (path.endsWith('/oauth/start')) {
        if (isBrowserFlow(body)) {
          browserStarted = true;
          return { status: 200, body: browserStartResponse() };
        }
        return { status: 200, body: startResponse('openai') };
      }
      if (path.endsWith('/oauth/complete')) {
        return browserStarted
          ? { status: 200, body: success }
          : {
              status: 202,
              body: { status: 'pending', poll_interval_secs: 30 },
            };
      }
      if (path.endsWith('/subscription/metadata')) {
        return {
          status: 200,
          body: { organization_metadata: null, subscription_metadata: null },
        };
      }
      return { status: 404, body: {} };
    };
    const rendered = renderDialog({
      mode: 'reconnect',
      upstream: upstream('openai_oauth'),
    });
    const dialog = rendered.dialog();
    expect(
      await within(dialog).findByText('Sign in with ChatGPT'),
    ).toBeDefined();
    expect(
      within(dialog).getByText(
        'The current connection keeps working until you finish signing in.',
      ),
    ).toBeDefined();
    fireEvent.click(
      within(dialog).getByRole('button', {
        name: 'Device sign-in turned off by your workspace? Use browser sign-in',
      }),
    );
    expect(
      await within(dialog).findByRole('link', {
        name: 'Sign in with ChatGPT',
      }),
    ).toBeDefined();
    expect(
      within(dialog).getByText(
        'The current connection keeps working until you paste the new code.',
      ),
    ).toBeDefined();
    const callbackUrl =
      'http://localhost:1455/auth/callback?code=ac_reconnect_123&state=openai-state';
    fireEvent.click(
      within(dialog).getByRole('link', { name: 'Sign in with ChatGPT' }),
    );
    fireEvent.change(within(dialog).getByLabelText('Authorization code'), {
      target: { value: callbackUrl },
    });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Connect' }));
    expect(
      await within(dialog).findByRole('button', { name: 'Done' }),
    ).toBeDefined();
  });

  test.each([
    ['openai_oauth', 'openai'] as const,
    ['gemini_oauth', 'gemini'] as const,
    ['xai_oauth', 'xai'] as const,
  ])(
    'reconnects %s through its provider OAuth flow',
    async (kind, provider) => {
      route = (path) => {
        if (path.endsWith('/oauth/start'))
          return { status: 200, body: startResponse(provider) };
        if (path.endsWith('/oauth/complete'))
          return { status: 200, body: success };
        if (path.endsWith('/subscription/metadata')) {
          return {
            status: 200,
            body: { organization_metadata: null, subscription_metadata: null },
          };
        }
        return { status: 404, body: {} };
      };
      const rendered = renderDialog({
        mode: 'reconnect',
        upstream: upstream(kind),
      });
      const dialog = rendered.dialog();
      if (provider === 'openai') {
        expect(
          await within(dialog).findByText('Sign in with ChatGPT'),
        ).toBeDefined();
      } else if (provider === 'xai') {
        expect(
          await within(dialog).findByRole('link', {
            name: 'Sign in with Grok',
          }),
        ).toBeDefined();
        expect(
          calls.find((call) => call.path.endsWith('/oauth/start'))?.body,
        ).toEqual({
          provider: 'xai',
          flow: 'device_code',
        });
      } else {
        expect(
          await within(dialog).findByText('Sign in with Google'),
        ).toBeDefined();
        fireEvent.click(
          within(dialog).getByRole('link', { name: 'Sign in with Google' }),
        );
        expect(
          within(dialog).getByText(/page that won't load/).textContent,
        ).toContain('localhost:51121');
        fireEvent.change(within(dialog).getByLabelText('Authorization code'), {
          target: {
            value:
              'http://localhost:51121/oauth-callback?code=gemini-code-1234567890&state=google-state',
          },
        });
        fireEvent.click(
          within(dialog).getByRole('button', { name: 'Connect' }),
        );
      }
      expect(calls.some((call) => call.path.endsWith('/oauth/start'))).toBe(
        true,
      );
      await waitFor(() =>
        expect(
          calls.some((call) => call.path.endsWith('/oauth/complete')),
        ).toBe(true),
      );
    },
  );
});

test('OpenAI reconnect loads stored identity without Anthropic metadata refresh', async () => {
  let completed = false;
  route = (path) => {
    if (path.endsWith('/oauth/start'))
      return { status: 200, body: browserStartResponse() };
    if (path.endsWith('/oauth/complete')) {
      completed = true;
      return { status: 200, body: { ...success, provider: 'openai' } };
    }
    if (path.endsWith('/subscription-metadata'))
      return {
        status: 200,
        body: {
          subscription_metadata: null,
          organization_metadata: null,
          account_email: 'openai@example.com',
          account_id: 'team-account-123',
          plan: completed ? 'team' : 'plus',
          project_id: null,
        },
      };
    return { status: 404, body: {} };
  };
  const rendered = renderDialog({
    mode: 'reconnect',
    upstream: upstream('openai_oauth'),
  });
  const dialog = rendered.dialog();
  fireEvent.click(
    await within(dialog).findByRole('link', { name: 'Sign in with ChatGPT' }),
  );
  fireEvent.change(within(dialog).getByLabelText('Authorization code'), {
    target: {
      value:
        'http://localhost:1455/auth/callback?code=ac_reconnect_123&state=openai-state',
    },
  });
  fireEvent.click(within(dialog).getByRole('button', { name: 'Connect' }));
  expect(
    await within(dialog).findByRole('button', { name: 'Done' }),
  ).toBeDefined();
  expect(within(dialog).getByText('openai@example.com')).toBeDefined();
  expect(
    within(dialog).getByText(/Team · Workspace: team-account-123/),
  ).toBeDefined();
  expect(
    calls.some((call) => call.path.endsWith('/subscription-metadata/refresh')),
  ).toBe(false);
});

test('Anthropic metadata refresh conflict offers another sign-in', async () => {
  route = (path) => {
    if (path.endsWith('/oauth/start')) {
      return {
        status: 200,
        body: {
          authorize_url: 'https://claude.ai/oauth/authorize?state=claude-state',
          state_token: 'claude-state',
          expires_at_unix_secs: Math.floor(Date.now() / 1000) + 900,
        },
      };
    }
    if (path.endsWith('/oauth/complete')) return { status: 200, body: success };
    if (path.endsWith('/subscription-metadata/refresh')) {
      return {
        status: 409,
        body: { error: 'stale_oauth_credential' },
      };
    }
    return { status: 404, body: {} };
  };
  const rendered = renderDialog({
    mode: 'reconnect',
    upstream: upstream('anthropic_oauth'),
  });
  const dialog = rendered.dialog();
  fireEvent.click(
    await within(dialog).findByRole('link', { name: 'Sign in with Claude' }),
  );
  fireEvent.change(within(dialog).getByLabelText('Authorization code'), {
    target: { value: 'claude-fixture-authorization-code' },
  });
  fireEvent.click(within(dialog).getByRole('button', { name: 'Connect' }));
  expect(
    await within(dialog).findByText('Reconnect to refresh account metadata.'),
  ).toBeDefined();
  expect(
    within(dialog).getByRole('button', { name: 'Sign in again' }),
  ).toBeDefined();
  expect(within(dialog).queryByRole('button', { name: 'Done' })).toBeNull();
});

describe('OAuth completion error messages', () => {
  test.each([
    [
      'token_exchange_rejected',
      'invalid_grant',
      'The code has expired.',
      'Google rejected the code (invalid_grant): The code has expired.',
    ],
    [
      'missing_project_id',
      null,
      '',
      'This Google account has no Gemini Code Assist project',
    ],
    [
      'missing_project_id',
      null,
      'No project was provisioned.',
      'This Google account has no Gemini Code Assist project: No project was provisioned.',
    ],
    [
      'load_code_assist_failed',
      null,
      'Access is denied.',
      'Google Code Assist could not load this account: Access is denied.',
    ],
    ['unexpected_error', null, 'Try later.', 'unexpected_error: Try later.'],
  ])(
    'maps %s without losing provider detail',
    (code, providerError, detail, expected) => {
      const error = new ApiError(
        400,
        code,
        { error: code, detail, provider_error: providerError },
        'Bad Request',
      );
      const message = oauthCompleteErrorMessage(error, 'gemini');
      expect(message).toBe(expected);
      expect(friendlyCompleteError(message)).toContain(expected);
      expect(message).not.toContain('Bad Request');
    },
  );

  test('uses a generic fallback for an unstructured failure', () => {
    expect(
      friendlyCompleteError(
        oauthCompleteErrorMessage(new Error('Network unavailable'), 'gemini'),
      ),
    ).toBe('Connection failed: Network unavailable');
  });

  test('renders a Google server error beside the code field', async () => {
    route = (path) => {
      if (path === '/admin/v1/oauth/draft/start')
        return { status: 200, body: startResponse('gemini') };
      if (path === '/admin/v1/oauth/draft/complete')
        return {
          status: 400,
          body: {
            error: 'token_exchange_rejected',
            provider_error: 'invalid_grant',
            detail: 'The authorization code was rejected.',
          },
        };
      return { status: 404, body: {} };
    };
    const rendered = renderDialog({ mode: 'create' });
    await chooseSubscription(rendered.dialog(), 'Gemini');
    const dialog = rendered.dialog();
    fireEvent.click(
      within(dialog).getByRole('link', { name: 'Sign in with Google' }),
    );
    fireEvent.change(within(dialog).getByLabelText('Authorization code'), {
      target: { value: `4/0AVGzR1${'a'.repeat(60)}` },
    });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Connect' }));
    expect(
      await within(dialog).findByText(
        /Google rejected the code \(invalid_grant\): The authorization code was rejected/,
      ),
    ).toBeDefined();
    expect(within(dialog).queryByText(/Bad Request/)).toBeNull();
  });
  test.each([
    ['openai', 'ChatGPT'],
    ['gemini', 'Google'],
  ] as const)(
    '%s account mismatch keeps the reconnect on the error path',
    async (provider, label) => {
      route = (path) => {
        if (path.endsWith('/oauth/start')) {
          return {
            status: 200,
            body:
              provider === 'openai'
                ? browserStartResponse()
                : startResponse('gemini'),
          };
        }
        if (path.endsWith('/oauth/complete')) {
          return {
            status: 409,
            body: {
              error: 'account_mismatch',
              detail: `Reconnect with the same ${label} account as the saved upstream.`,
            },
          };
        }
        return { status: 404, body: {} };
      };

      const rendered = renderDialog({
        mode: 'reconnect',
        upstream: upstream(`${provider}_oauth`),
      });
      const dialog = rendered.dialog();
      fireEvent.click(
        await within(dialog).findByRole('link', {
          name:
            provider === 'openai'
              ? 'Sign in with ChatGPT'
              : 'Sign in with Google',
        }),
      );
      fireEvent.change(within(dialog).getByLabelText('Authorization code'), {
        target: {
          value:
            provider === 'openai'
              ? 'http://localhost:1455/auth/callback?code=ac_mismatch_1234567890abcdef&state=openai-state'
              : 'http://localhost:51121/oauth-callback?code=gemini-mismatch-1234567890&state=google-state',
        },
      });
      fireEvent.click(within(dialog).getByRole('button', { name: 'Connect' }));

      expect(
        await within(dialog).findByText(
          new RegExp(`Reconnect with the same ${label} account`),
        ),
      ).toBeDefined();
      expect(within(dialog).queryByRole('button', { name: 'Done' })).toBeNull();
      expect(
        within(dialog).queryByText(
          /bills the new account|A different Claude account|Before|Now/,
        ),
      ).toBeNull();
    },
  );
});

describe('provider account cards', () => {
  test.each([
    ['team', 'ChatGPT Team'],
    ['pro', 'ChatGPT Pro 200'],
    ['plus', 'ChatGPT Plus'],
    ['prolite', 'ChatGPT Pro 100'],
    ['promax', 'ChatGPT Pro 500'],
    ['future_plan', 'ChatGPT Future Plan'],
  ])('renders ChatGPT %s email, plan and workspace', (plan, label) => {
    const account = identityOfResult({
      organization_metadata: null,
      account_email: 'openai@example.com',
      account_id: 'workspace-account-123',
      plan,
      project_id: null,
    });
    render(<AccountCard provider="openai" account={account} />);
    expect(screen.getByText('openai@example.com')).toBeDefined();
    expect(screen.getByText(/Workspace: workspace-account-123/)).toBeDefined();
    expect(
      screen.getByText(`${label} · Workspace: workspace-account-123`),
    ).toBeDefined();
    expect(screen.queryByText('No account connected yet')).toBeNull();
  });

  test.each([
    ['anthropic', 'default_claude_max_20x', null, 'Claude Ultra'],
    ['anthropic', 'default_claude_max_5x', null, 'Claude Max'],
    ['gemini', 'g1-ultra-tier', 'Google AI Ultra', 'Google AI Ultra'],
    ['gemini', 'future-tier', 'Provider Future Plan', 'Provider Future Plan'],
    ['gemini', 'future-tier', null, 'Future Tier'],
  ] as const)(
    'uses the shared %s plan in connect cards',
    (provider, plan, planName, label) => {
      const organizationMetadata: OrganizationMetadataInner | null =
        provider === 'anthropic'
          ? {
              organization_uuid: 'example-organization',
              organization_name: null,
              organization_type: 'claude_max',
              rate_limit_tier: plan,
              has_extra_usage_enabled: null,
              billing_type: null,
              subscription_created_at_unix_secs: null,
              account_email: null,
              account_display_name: null,
              account_uuid: null,
              overage_credit_amount_minor_units: null,
              overage_credit_currency: null,
              overage_credit_granted: null,
              overage_credit_eligible: null,
              observed_at_unix_millis: 0,
              last_error: null,
              raw_profile: null,
              raw_overage_grant: null,
            }
          : null;
      const account = identityOfResult({
        organization_metadata: organizationMetadata,
        account_email: 'operator@example.com',
        account_name: 'Example Operator',
        account_id: null,
        project_id: provider === 'gemini' ? 'example-project' : null,
        plan: provider === 'anthropic' ? null : plan,
        plan_name: planName,
      });
      render(<AccountCard provider={provider} account={account} />);
      expect(screen.getByText(new RegExp(label))).toBeDefined();
      expect(screen.getAllByText('operator@example.com')).toHaveLength(1);
    },
  );
});

describe('provider-aware reconnect result copy', () => {
  test.each([
    ['anthropic', 'Claude account'],
    ['openai', 'OpenAI account'],
    ['gemini', 'Gemini account'],
  ] as const)(
    'uses the selected provider for sparse accounts',
    (provider, label) => {
      render(
        <AccountCard
          provider={provider}
          account={accountIdentity({
            email: 'sparse@example.com',
            accountUuid: null,
          })}
        />,
      );

      expect(screen.getByText(label)).toBeDefined();
      if (provider !== 'anthropic')
        expect(screen.queryByText('Claude account')).toBeNull();
    },
  );
  test.each([
    ['openai', 'ChatGPT Team'],
    ['gemini', 'Provider Team'],
  ] as const)('does not use Claude plan names for %s', (provider, label) => {
    render(
      <AccountCard
        provider={provider}
        account={accountIdentity({
          plan: 'team',
          planName: provider === 'gemini' ? 'Provider Team' : null,
        })}
      />,
    );

    expect(
      screen.getByText(
        provider === 'openai' ? `${label} · Workspace: account-uuid` : label,
      ),
    ).toBeDefined();
    expect(screen.queryByText(/Claude (Max|Pro|Team|Enterprise)/)).toBeNull();
  });

  test.each([
    ['anthropic', 'Same account as before — nothing else changed.'],
    ['openai', 'Same ChatGPT account as before — nothing else changed.'],
    ['gemini', 'Same Google account as before — nothing else changed.'],
  ] as const)('identifies the same %s account', (provider, copy) => {
    render(
      <IdentityVerdictNotice
        outcome={reconnectOutcome(provider, { verdict: 'same' })}
      />,
    );

    expect(screen.getByText(copy)).toBeDefined();
  });

  test.each(['anthropic', 'openai', 'gemini'] as const)(
    'keeps %s unknown when identity data is missing',
    (provider) => {
      render(
        <IdentityVerdictNotice
          outcome={reconnectOutcome(provider, {
            account: null,
            verdict: 'unknown',
          })}
        />,
      );

      expect(
        screen.getByText(
          'Connected. Account details are still loading — check the Subscription card to confirm which account this is.',
        ),
      ).toBeDefined();
      expect(
        screen.queryByText(/Claude account|ChatGPT account|Google account/),
      ).toBeNull();
    },
  );

  test('shows Gemini project context only when supplied', () => {
    const { rerender } = render(
      <AccountCard
        provider="gemini"
        account={accountIdentity({
          email: 'gemini@example.com',
          accountUuid: null,
          projectId: 'code-assist-project',
        })}
      />,
    );
    expect(screen.getByText('Project: code-assist-project')).toBeDefined();

    rerender(
      <AccountCard
        provider="gemini"
        account={accountIdentity({
          email: 'gemini@example.com',
          accountUuid: null,
          projectId: null,
        })}
      />,
    );
    expect(screen.queryByText(/Project:/)).toBeNull();
  });

  test.each(['anthropic', 'openai', 'gemini'] as const)(
    'describes %s refreshing credentials as automatically renewed',
    (provider) => {
      render(<TokenLifetimeNote outcome={reconnectOutcome(provider)} />);

      expect(
        screen.getByText('Refreshing connection — renews automatically.'),
      ).toBeDefined();
      expect(
        screen.queryByText(
          /Long-lived connection|no renewal|no sign-in needed/,
        ),
      ).toBeNull();
    },
  );

  test.each(['anthropic', 'openai', 'gemini'] as const)(
    'preserves long-lived copy for %s',
    (provider) => {
      render(
        <TokenLifetimeNote
          outcome={reconnectOutcome(provider, {
            mode: 'long_lived_365d',
            grantedExpiresInSecs: null,
          })}
        />,
      );

      expect(
        screen.getByText(
          'Long-lived connection — it needs no renewal until it expires.',
        ),
      ).toBeDefined();
    },
  );

  test('preserves Anthropic fallback guidance', () => {
    render(
      <TokenLifetimeNote
        outcome={reconnectOutcome('anthropic', {
          longLivedFallback: true,
          fallbackReason: 'scope_rejected',
        })}
      />,
    );

    expect(
      screen
        .getByTestId('oauth-long-lived-fallback-notice')
        .getAttribute('data-reason'),
    ).toBe('scope_rejected');
    expect(screen.getByText(/oauth\.anthropic\.scopes/)).toBeDefined();
  });

  test('keeps UUID-first and email-fallback identity comparison', () => {
    expect(
      compareIdentity(
        accountIdentity({ email: 'same@example.com', accountUuid: 'uuid-a' }),
        accountIdentity({
          email: 'different@example.com',
          accountUuid: 'uuid-a',
        }),
      ),
    ).toBe('same');
    expect(
      compareIdentity(
        accountIdentity({ email: 'same@example.com', accountUuid: 'uuid-a' }),
        accountIdentity({ email: 'same@example.com', accountUuid: 'uuid-b' }),
      ),
    ).toBe('different');
    expect(
      compareIdentity(
        accountIdentity({ email: 'same@example.com', accountUuid: null }),
        accountIdentity({ email: 'same@example.com', accountUuid: null }),
      ),
    ).toBe('same');
    expect(
      compareIdentity(
        accountIdentity({ email: 'before@example.com', accountUuid: 'uuid-a' }),
        accountIdentity({ email: 'after@example.com', accountUuid: null }),
      ),
    ).toBe('different');
    expect(
      compareIdentity(
        accountIdentity({ email: 'before@example.com', accountUuid: 'uuid-a' }),
        accountIdentity({
          email: null,
          accountUuid: null,
          projectId: 'project-only',
        }),
      ),
    ).toBe('unknown');
  });
});
